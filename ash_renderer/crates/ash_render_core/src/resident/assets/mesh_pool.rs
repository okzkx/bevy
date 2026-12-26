//! 网格大池：顶点/索引两条 DEVICE_LOCAL 池 + bump/空闲合并分配 + 按资产身份去重的驻留缓存。
//!
//! 1. **分配**：顶点区间按 [`VERTEX_STRIDE`](crate::core::asset::mesh_convert::VERTEX_STRIDE)（36B）对齐，索引区间按
//!    4B（U32）对齐。空闲表在 `drain_graveyard` 时合并相邻空洞，`alloc` first-fit 优先复用，
//!    `ensure_capacity` 感知单块最大空洞避免无谓扩容。
//! 2. **扩容迁移**：跳过 `size == 0` 的空拷贝（防 `VUID-vkCmdCopyBuffer-size-01988`），先等全部
//!    在飞上传 → 建新池 → 迁移非空数据 → 等迁移完成 → 等 `wait_draws` → 销毁旧池。
//! 3. **回收**：卸载/替换换下的旧区间先进待回收账，排空等双条件（图形 fence + 上传票据）后合并归还。

use std::collections::HashMap;
use std::time::Instant;

use ash::{vk, Device};
use bevy::asset::AssetId;
use bevy::log::{debug, info};
use bevy::mesh::Mesh;

use crate::error::{Result, VulkanError};
use crate::core::device::buffer::{
    align_up, BufferHandle, BufferRole, GpuBuffer, MemoryContract,
};
use crate::core::device::context::Context;
use crate::core::device::transfer::{CopyRegion, UploadBatch, Uploader};

pub use super::mesh_slot::{MaintenanceLedger, MeshSlot, PoolRange, RecycleLedger};
use super::mesh_slot::{coalesce_free_ranges, extra_bump_needed};

/// 顶点/索引 DEVICE_LOCAL 大池 + 资产身份驻留缓存。
#[derive(bevy::prelude::Resource)]
pub struct MeshPool {
    device: Device,
    contract: MemoryContract,
    sharing_families: Vec<u32>,
    vertex: Option<GpuBuffer>,
    index: Option<GpuBuffer>,
    capacity_vertex: u64,
    capacity_index: u64,
    used_vertex: u64,
    used_index: u64,
    residency: HashMap<AssetId<Mesh>, MeshSlot>,
    /// 待回收的旧区间（顶点, 索引, 票据）：在飞 draw 可能还在读，排空前不得复用。
    graveyard: Vec<(PoolRange, PoolRange, u64)>,
    /// 已回收且合并过的可复用空洞，alloc first-fit 优先取。
    free_vertex: Vec<PoolRange>,
    free_index: Vec<PoolRange>,
    ledger: MaintenanceLedger,
    recycled: RecycleLedger,
    ray_tracing: bool,
}

impl MeshPool {
    /// 空池：第一次 [`Self::ensure_capacity`] 才按需分配。
    pub fn new(ctx: &Context, ray_tracing: bool) -> Self {
        Self {
            device: ctx.device.clone(),
            contract: ctx.memory_contract().clone(),
            sharing_families: ctx.sharing_families(),
            vertex: None,
            index: None,
            capacity_vertex: 0,
            capacity_index: 0,
            used_vertex: 0,
            used_index: 0,
            residency: HashMap::new(),
            graveyard: Vec::new(),
            free_vertex: Vec::new(),
            free_index: Vec::new(),
            ledger: MaintenanceLedger::default(),
            recycled: RecycleLedger::default(),
            ray_tracing,
        }
    }

    #[must_use]
    pub fn vertex_buffer(&self) -> Option<BufferHandle> {
        self.vertex.as_ref().map(GpuBuffer::buffer)
    }

    #[must_use]
    pub fn index_buffer(&self) -> Option<BufferHandle> {
        self.index.as_ref().map(GpuBuffer::buffer)
    }

    #[must_use]
    pub fn vertex_buffer_info(&self) -> Option<(BufferHandle, u64)> {
        self.vertex
            .as_ref()
            .map(|b| (b.buffer(), b.allocation_size()))
    }

    #[must_use]
    pub fn index_buffer_info(&self) -> Option<(BufferHandle, u64)> {
        self.index
            .as_ref()
            .map(|b| (b.buffer(), b.allocation_size()))
    }

    #[must_use]
    pub fn vertex_address(&self) -> Option<vk::DeviceAddress> {
        let buffer = self.vertex.as_ref()?.buffer();
        self.ray_tracing.then(|| self.buffer_address(buffer))
    }

    #[must_use]
    pub fn index_address(&self) -> Option<vk::DeviceAddress> {
        let buffer = self.index.as_ref()?.buffer();
        self.ray_tracing.then(|| self.buffer_address(buffer))
    }

    fn buffer_address(&self, buffer: BufferHandle) -> vk::DeviceAddress {
        unsafe {
            self.device.get_buffer_device_address(
                &vk::BufferDeviceAddressInfo::default().buffer(buffer.raw()),
            )
        }
    }

    #[must_use]
    pub fn resident(&self, id: AssetId<Mesh>) -> Option<&MeshSlot> {
        self.residency.get(&id)
    }

    #[must_use]
    pub fn resident_count(&self) -> usize {
        self.residency.len()
    }

    #[must_use]
    pub fn maintenance_ledger(&self) -> MaintenanceLedger {
        self.ledger
    }

    #[must_use]
    pub fn usage(&self) -> ((u64, u64), (u64, u64)) {
        (
            (self.used_vertex, self.capacity_vertex),
            (self.used_index, self.capacity_index),
        )
    }

    #[must_use]
    pub fn recycle_ledger(&self) -> RecycleLedger {
        let mut r = self.recycled;
        r.graveyard_groups = self.graveyard.len();
        r.free_ranges = self.free_vertex.len() + self.free_index.len();
        r.free_vertex_bytes = self.free_vertex.iter().map(|x| x.size).sum();
        r.free_index_bytes = self.free_index.iter().map(|x| x.size).sum();
        let (v, i) = self.residency.values().fold((0u64, 0u64), |(v, i), s| {
            (v + s.vertex.size, i + s.index.size)
        });
        r.resident_vertex_bytes = v;
        r.resident_index_bytes = i;
        r
    }

    /// 保证"已用 + 需新划"放得下（先计入合并后单块最大可复用空洞）：够用直接返回，
    /// 不够则首次建池或扩容迁移。跳过 `size == 0` 拷贝以防 `VUID-vkCmdCopyBuffer-size-01988`。
    ///
    /// # Errors
    /// 新池分配/迁移拷贝提交失败，或等待失败。
    pub fn ensure_capacity(
        &mut self,
        uploader: &mut Uploader,
        extra_vertex: u64,
        extra_index: u64,
        wait_draws: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        let need_vertex = self.used_vertex + extra_bump_needed(&self.free_vertex, extra_vertex);
        let need_index = self.used_index + extra_bump_needed(&self.free_index, extra_index);
        if self.vertex.is_some()
            && need_vertex <= self.capacity_vertex
            && self.index.is_some()
            && need_index <= self.capacity_index
        {
            return Ok(());
        }
        let new_vertex_cap = Self::next_capacity(need_vertex, self.capacity_vertex);
        let new_index_cap = Self::next_capacity(need_index, self.capacity_index);
        let old_pools = self.vertex_buffer().zip(self.index_buffer());
        let migrating = old_pools.is_some();
        let pause = Instant::now();
        if migrating {
            uploader.wait_all_uploads()?;
        }
        let new_vertex = GpuBuffer::create_with_families(
            &self.device,
            &self.contract,
            new_vertex_cap,
            self.pool_role(),
            &self.sharing_families,
        )?;
        let new_index = GpuBuffer::create_with_families(
            &self.device,
            &self.contract,
            new_index_cap,
            self.pool_role(),
            &self.sharing_families,
        )?;
        if let Some((old_vertex, old_index)) = old_pools {
            let device_copies = build_migration_copies(
                old_vertex.raw(),
                new_vertex.buffer().raw(),
                self.used_vertex,
                old_index.raw(),
                new_index.buffer().raw(),
                self.used_index,
            );
            if !device_copies.is_empty() {
                let ticket = uploader
                    .submit_batch(UploadBatch {
                        device_copies,
                        ..Default::default()
                    })?
                    .ok_or_else(|| {
                        VulkanError::Contract("内部矛盾:迁移批含拷贝却未产生提交".into())
                    })?;
                // 等待超时或报错退出前先排空设备，防止局部变量 new_vertex/new_index 析构仍在拷贝中的在飞缓冲
                uploader.wait_until(ticket).inspect_err(|_| unsafe {
                    let _ = self.device.device_wait_idle();
                })?;
            }
            // 等全部帧槽 fence：没有在飞 draw 还在读旧池，之后才能销毁旧池
            wait_draws()?;
        }
        let pause_ms = pause.elapsed().as_millis();
        if migrating {
            info!(
                "池扩容维护:顶点 {old_v}B→{new_v}B 索引 {old_i}B→{new_i}B,迁移 {mv}B+{mi}B(停顿 {pause_ms}ms)",
                old_v = self.capacity_vertex,
                new_v = new_vertex_cap,
                old_i = self.capacity_index,
                new_i = new_index_cap,
                mv = self.used_vertex,
                mi = self.used_index,
            );
        } else {
            info!(
                "池初建:顶点 {new_vertex_cap}B 索引 {new_index_cap}B(按当时收齐的需求 + 余量,懒分配不预付)"
            );
        }
        self.vertex = Some(new_vertex);
        self.index = Some(new_index);
        self.capacity_vertex = new_vertex_cap;
        self.capacity_index = new_index_cap;
        if migrating {
            self.ledger.grow_count += 1;
            self.ledger.pause_ms_total += pause_ms;
        }
        Ok(())
    }

    fn pool_role(&self) -> BufferRole {
        if self.ray_tracing {
            BufferRole::RayTracingPool
        } else {
            BufferRole::DevicePool
        }
    }

    fn next_capacity(needed: u64, current: u64) -> u64 {
        const MIB: u64 = 1024 * 1024;
        let target = needed
            .saturating_add(needed / 3)
            .max(current.saturating_mul(2))
            .max(MIB);
        align_up(target, MIB)
    }

    /// 分一段顶点区间和一段索引区间：先 first-fit 复用空洞，没有合适的才从 bump 游标划新。
    pub fn alloc(&mut self, vertex_size: u64, index_size: u64) -> (PoolRange, PoolRange) {
        let vertex = Self::take_range(&mut self.free_vertex, &mut self.used_vertex, vertex_size);
        let index = Self::take_range(&mut self.free_index, &mut self.used_index, index_size);
        debug_assert!(
            vertex.offset + vertex.size <= self.capacity_vertex
                && index.offset + index.size <= self.capacity_index,
            "alloc 前必须先 ensure_capacity(bump 不做静默扩容)"
        );
        (vertex, index)
    }

    /// first-fit 取一段区间：`size` 须是对齐倍数（顶点 36B、索引 4B），余量偏移保持对齐。
    fn take_range(free: &mut Vec<PoolRange>, used: &mut u64, size: u64) -> PoolRange {
        debug_assert!(size > 0, "零长区间不进池(转换产物必有内容)");
        if let Some(pos) = free.iter().position(|r| r.size >= size) {
            let r = free.remove(pos);
            if r.size > size {
                free.push(PoolRange {
                    offset: r.offset + size,
                    size: r.size - size,
                });
            }
            return PoolRange {
                offset: r.offset,
                size,
            };
        }
        let offset = *used;
        *used = offset + size;
        PoolRange { offset, size }
    }

    pub fn retire(&mut self, id: AssetId<Mesh>) -> Option<(u64, u64)> {
        let slot = self.residency.remove(&id)?;
        self.bury(&slot);
        Some((slot.vertex.size, slot.index.size))
    }

    fn bury(&mut self, slot: &MeshSlot) {
        self.graveyard.push((slot.vertex, slot.index, slot.ticket));
        self.recycled.retired_slots_total += 1;
        self.recycled.retired_vertex_bytes_total += slot.vertex.size;
        self.recycled.retired_index_bytes_total += slot.index.size;
    }

    /// 排空待回收账并合并相邻空闲区间：等待图形 fence 与上传票据双条件齐备后归还。
    ///
    /// # Errors
    /// 等待失败（待回收账保留，下帧重试）。
    pub fn drain_graveyard(
        &mut self,
        uploader: &Uploader,
        wait_draws: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        if self.graveyard.is_empty() {
            return Ok(());
        }
        wait_draws()?;
        let max_ticket = self
            .graveyard
            .iter()
            .map(|(_, _, ticket)| *ticket)
            .max()
            .unwrap_or(0);
        uploader.wait_until(max_ticket)?;
        let count = self.graveyard.len();
        for (vertex, index, _) in self.graveyard.drain(..) {
            self.free_vertex.push(vertex);
            self.free_index.push(index);
        }
        coalesce_free_ranges(&mut self.free_vertex);
        coalesce_free_ranges(&mut self.free_index);
        debug!("网格区间待回收队列排空并合并空洞:归还 {count} 组区间");
        Ok(())
    }

    /// 登记驻留：批次提交成功拿到票据后调用。
    ///
    /// # Errors
    /// 该资产身份已有驻留条目（调用方去重出错）。
    pub fn commit(&mut self, id: AssetId<Mesh>, slot: MeshSlot) -> Result<()> {
        if self.residency.insert(id, slot).is_some() {
            return Err(VulkanError::Contract(format!(
                "驻留缓存重复登记同身份资产 {id:?}——上传编排的去重判定被打破"
            )));
        }
        Ok(())
    }

    /// 同身份内容替换：换上新条目并返回旧条目，旧区间进待回收账。
    #[must_use]
    pub fn replace(&mut self, id: AssetId<Mesh>, slot: MeshSlot) -> Option<MeshSlot> {
        let old = self.residency.insert(id, slot);
        if let Some(old) = &old {
            self.bury(old);
        }
        old
    }
}

/// 组装扩容迁移拷贝段：过滤掉 `size == 0` 的空池，避免触发 `VUID-vkCmdCopyBuffer-size-01988`。
fn build_migration_copies(
    old_vertex: vk::Buffer,
    new_vertex: vk::Buffer,
    used_vertex: u64,
    old_index: vk::Buffer,
    new_index: vk::Buffer,
    used_index: u64,
) -> Vec<CopyRegion> {
    let mut copies = Vec::with_capacity(2);
    if used_vertex > 0 {
        copies.push(CopyRegion {
            src: old_vertex,
            dst: new_vertex,
            src_offset: 0,
            dst_offset: 0,
            size: used_vertex,
        });
    }
    if used_index > 0 {
        copies.push(CopyRegion {
            src: old_index,
            dst: new_index,
            src_offset: 0,
            dst_offset: 0,
            size: used_index,
        });
    }
    copies
}

#[cfg(test)]
mod tests {
    use ash::vk::Handle;

    use super::*;

    #[test]
    fn migration_copies_skip_zero_size_buffers() {
        let a = vk::Buffer::from_raw(1);
        let b = vk::Buffer::from_raw(2);
        let c = vk::Buffer::from_raw(3);
        let d = vk::Buffer::from_raw(4);
        assert!(build_migration_copies(a, b, 0, c, d, 0).is_empty());
        let only_v = build_migration_copies(a, b, 36, c, d, 0);
        assert_eq!(only_v.len(), 1);
        assert_eq!(only_v[0].size, 36);
        let both = build_migration_copies(a, b, 72, c, d, 12);
        assert_eq!(both.len(), 2);
    }
}
