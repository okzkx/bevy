//! BLAS 注册表：按 mesh 资产身份缓存加速结构，构建输入直接指 `MeshPool` 的顶点/索引区间
//!（不复制几何）。生命周期由驻留事件驱动——`ensure_build` 在资产锚定某行的记录写入时排建，
//! `retire` 在资产退场/换内容时排销毁（含未录制的 `pending` 立即取消）；已建成对象的销毁
//! 要等在飞帧用完（[`BlasRegistry::drain`]）。
//!
//! 首版每个 BLAS 一条独立 storage buffer + AS 对象 + scratch buffer，offset 恒 0
//!（AS 存储 offset 必须 256 倍数，VUID-03734 天然满足）。合并构建：一次
//! `cmd_build_acceleration_structures` 带本帧全部待建条目，每条独立 scratch（不得共用同一段）。

use std::collections::HashMap;
use std::hash::Hash;

use ash::{vk, Device};
use bevy::asset::AssetId;
use bevy::log::{debug, info};
use bevy::mesh::Mesh;

use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::device::buffer::{align_up, BufferHandle, BufferRole, GpuBuffer};
use ash_render_core::core::device::context::Context;
use ash_render_core::core::device::ray_tracing_support::RayTracingProperties;
use ash_render_core::resident::assets::mesh_pool::MeshSlot;

/// 构造期间保护刚创建的 AS 句柄：若后续分配/校验失败，确保在 `storage` Drop 之前先销毁 AS。
struct AsGuard<'a> {
    accel: &'a ash::khr::acceleration_structure::Device,
    handle: vk::AccelerationStructureKHR,
}

impl<'a> AsGuard<'a> {
    fn new(
        accel: &'a ash::khr::acceleration_structure::Device,
        handle: vk::AccelerationStructureKHR,
    ) -> Self {
        Self { accel, handle }
    }

    fn take(mut self) -> vk::AccelerationStructureKHR {
        let handle = self.handle;
        self.handle = vk::AccelerationStructureKHR::null();
        handle
    }
}

impl Drop for AsGuard<'_> {
    fn drop(&mut self) {
        if self.handle != vk::AccelerationStructureKHR::null() {
            unsafe { self.accel.destroy_acceleration_structure(self.handle, None) };
        }
    }
}

/// 一个已建成的 BLAS：AS 对象、它引用的存储 buffer（保活）与设备地址。
struct BlasEntry {
    as_: vk::AccelerationStructureKHR,
    /// AS 引用这块内存，必须与 AS 同寿命（先销毁 AS 再释放 buffer）。
    storage: GpuBuffer,
    address: vk::DeviceAddress,
}

/// 一条待建 BLAS：构建输入（地址 + 计数）、scratch 与 AS 对象都已就绪，
/// 只差一帧 ② 段录构建命令。
struct PendingBuild {
    id: AssetId<Mesh>,
    as_: vk::AccelerationStructureKHR,
    storage: GpuBuffer,
    scratch: GpuBuffer,
    /// AS 创建后即可确定的设备地址，供同帧 BLAS 地址表提前写入、同帧 TLAS 立即消费。
    address: vk::DeviceAddress,
    /// scratch 在 buffer 内的可用地址（按 minScratchOffsetAlignment 向上取整后）。
    scratch_address: vk::DeviceAddress,
    /// **池内偏移**而不是绝对地址：排建与录命令之间网格池可能扩容迁移（地址变、旧 buffer
    /// 销毁），绝对地址留到 `record_builds` 用当帧的池基址现拼（VUID-11364 实抓）。
    vertex_offset: u64,
    index_offset: u64,
    vertex_count: u32,
    primitive_count: u32,
}

/// 从已建成缓存与待建队列同步摘除指定身份（纯逻辑提取，便于无设备单测退场清理）。
fn retire_from_queues<K: Eq + Hash, E, P>(
    entries: &mut HashMap<K, E>,
    pending: &mut Vec<P>,
    id: &K,
    pending_id: impl Fn(&P) -> &K,
) -> (Option<E>, Vec<P>) {
    let entry = entries.remove(id);
    let mut cancelled = Vec::new();
    let mut i = 0;
    while i < pending.len() {
        if pending_id(&pending[i]) == id {
            cancelled.push(pending.swap_remove(i));
        } else {
            i += 1;
        }
    }
    (entry, cancelled)
}

/// BLAS 注册表。`generation` 在建成/销毁时递增，地址表据此决定要不要整表重写。
pub struct BlasRegistry {
    device: Device,
    accel: ash::khr::acceleration_structure::Device,
    entries: HashMap<AssetId<Mesh>, BlasEntry>,
    pending: Vec<PendingBuild>,
    /// 已排销毁的 (AS, storage)：等 `drain` 的 `wait` 之后才拆。
    retired: Vec<(vk::AccelerationStructureKHR, GpuBuffer)>,
    /// 构建命令用过的 scratch：录完的一帧还要执行，下一次 `drain` 才释放。
    scratch_graveyard: Vec<GpuBuffer>,
    generation: u64,
}

impl BlasRegistry {
    pub(crate) fn new(device: &Device, accel: &ash::khr::acceleration_structure::Device) -> Self {
        Self {
            device: device.clone(),
            accel: accel.clone(),
            entries: HashMap::new(),
            pending: Vec::new(),
            retired: Vec::new(),
            scratch_graveyard: Vec::new(),
            generation: 0,
        }
    }

    /// 排建一份 BLAS（幂等：已建成/已排队直接返回 false）。构建输入是 `MeshPool` 的区间。
    ///
    /// # Errors
    /// 构建尺寸查询失败、storage/scratch 分配失败、AS 对象创建失败。
    pub(crate) fn ensure_build(
        &mut self,
        ctx: &Context,
        properties: RayTracingProperties,
        id: AssetId<Mesh>,
        slot: &MeshSlot,
        vertex_buffer: BufferHandle,
        index_buffer: BufferHandle,
    ) -> Result<bool> {
        if self.entries.contains_key(&id) || self.pending.iter().any(|p| p.id == id) {
            return Ok(false);
        }
        if slot.index_count < 3 || slot.vertex_count == 0 {
            return Ok(false);
        }
        // Safety：BlasRegistry 仅在 BDA 启用时创建，几何大池缓冲创建时携带 BDA 用途且存活。
        let vertex_address = unsafe { ctx.buffer_address(vertex_buffer) } + slot.vertex.offset;
        let index_address = unsafe { ctx.buffer_address(index_buffer) } + slot.index.offset;
        let primitive_count = slot.index_count / 3;
        let triangles = vk::AccelerationStructureGeometryTrianglesDataKHR::default()
            .vertex_format(vk::Format::R32G32B32_SFLOAT)
            .vertex_data(vk::DeviceOrHostAddressConstKHR {
                device_address: vertex_address,
            })
            .vertex_stride(ash_render_core::core::asset::mesh_convert::VERTEX_STRIDE)
            .max_vertex(slot.vertex_count - 1)
            .index_type(vk::IndexType::UINT32)
            .index_data(vk::DeviceOrHostAddressConstKHR {
                device_address: index_address,
            });
        let geometry = vk::AccelerationStructureGeometryKHR::default()
            .geometry_type(vk::GeometryTypeKHR::TRIANGLES)
            .geometry(vk::AccelerationStructureGeometryDataKHR { triangles })
            .flags(vk::GeometryFlagsKHR::OPAQUE);
        let build_info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
            .ty(vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL)
            .flags(vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE)
            .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
            .geometries(std::slice::from_ref(&geometry));
        let mut sizes = vk::AccelerationStructureBuildSizesInfoKHR::default();
        unsafe {
            self.accel.get_acceleration_structure_build_sizes(
                vk::AccelerationStructureBuildTypeKHR::DEVICE,
                &build_info,
                &[primitive_count],
                &mut sizes,
            );
        }
        if sizes.acceleration_structure_size == 0 || sizes.build_scratch_size == 0 {
            return Err(VulkanError::Contract(format!(
                "BLAS 构建尺寸为 0（{id:?}，{primitive_count} 三角形）——几何区间形状可疑"
            )));
        }
        // 声明顺序锁定回滚析构序：storage 先于 as_guard 声明，出错时先拆 AS 再放 storage。
        let storage = GpuBuffer::create(
            &self.device,
            ctx.memory_contract(),
            sizes.acceleration_structure_size,
            BufferRole::AccelerationStructureStorage,
        )?;
        let as_guard = AsGuard::new(
            &self.accel,
            unsafe {
                self.accel.create_acceleration_structure(
                    &vk::AccelerationStructureCreateInfoKHR::default()
                        .buffer(storage.buffer().raw())
                        .offset(0)
                        .size(sizes.acceleration_structure_size)
                        .ty(vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL),
                    None,
                )
            }
            .map_err(|e| VulkanError::Init(format!("创建 BLAS 对象失败（{id:?}）: {e}")))?,
        );
        // scratch 多分配一个对齐窗口：偏移必须满足 minScratchOffsetAlignment（VUID-03708），
        // 缓冲基地址不保证满足，按取整后的地址切一段
        let scratch_align =
            u64::from(properties.min_acceleration_structure_scratch_offset_alignment).max(1);
        let scratch = GpuBuffer::create(
            &self.device,
            ctx.memory_contract(),
            sizes.build_scratch_size + scratch_align,
            BufferRole::AccelerationStructureScratch,
        )?;
        // Safety：scratch 为 AccelerationStructureScratch（带 BDA 用途）且刚分配存活。
        let base = unsafe { ctx.buffer_address(scratch.buffer()) };
        let scratch_address = align_up(base, scratch_align) as vk::DeviceAddress;
        let scratch_offset = scratch_address - base;
        if scratch_offset + sizes.build_scratch_size > scratch.allocation_size() {
            return Err(VulkanError::Contract(
                "AS scratch 对齐窗口越界（分配大小不足）".into(),
            ));
        }
        let as_ = as_guard.take();
        let address = unsafe {
            self.accel.get_acceleration_structure_device_address(
                &vk::AccelerationStructureDeviceAddressInfoKHR::default()
                    .acceleration_structure(as_),
            )
        };
        debug!(
            "BLAS 排建: {id:?} {primitive_count} 三角形，storage {}B + scratch {}B（build_scratch {}B）",
            sizes.acceleration_structure_size,
            scratch.allocation_size(),
            sizes.build_scratch_size,
        );
        self.pending.push(PendingBuild {
            id,
            as_,
            storage,
            scratch,
            address,
            scratch_address,
            vertex_offset: slot.vertex.offset,
            index_offset: slot.index.offset,
            vertex_count: slot.vertex_count,
            primitive_count,
        });
        // 排建即递增代际，使本帧 BLAS 地址表立即填入有效地址并在同帧 BLAS→屏障→TLAS 链路就绪。
        self.generation += 1;
        Ok(true)
    }

    /// 录本帧全部待建 BLAS（一次 `cmd_build_acceleration_structures`），返回条数。
    /// 录完的 scratch 进停尸房（命令还要执行一帧），AS/storage 转正进缓存。
    ///
    /// `vertex_base`/`index_base` 是**本帧**网格池的设备基址（调用方现取）：排建到录制之间
    /// 池可能扩容迁移，用排建时的旧地址会指向已销毁的 buffer（VUID-11364，实抓设备丢失）。
    pub(crate) fn record_builds(
        &mut self,
        cb: vk::CommandBuffer,
        vertex_base: vk::DeviceAddress,
        index_base: vk::DeviceAddress,
    ) -> usize {
        if self.pending.is_empty() {
            return 0;
        }
        let geoms: Vec<vk::AccelerationStructureGeometryKHR> = self
            .pending
            .iter()
            .map(|p| {
                let triangles = vk::AccelerationStructureGeometryTrianglesDataKHR::default()
                    .vertex_format(vk::Format::R32G32B32_SFLOAT)
                    .vertex_data(vk::DeviceOrHostAddressConstKHR {
                        device_address: vertex_base + p.vertex_offset,
                    })
                    .vertex_stride(ash_render_core::core::asset::mesh_convert::VERTEX_STRIDE)
                    .max_vertex(p.vertex_count - 1)
                    .index_type(vk::IndexType::UINT32)
                    .index_data(vk::DeviceOrHostAddressConstKHR {
                        device_address: index_base + p.index_offset,
                    });
                vk::AccelerationStructureGeometryKHR::default()
                    .geometry_type(vk::GeometryTypeKHR::TRIANGLES)
                    .geometry(vk::AccelerationStructureGeometryDataKHR { triangles })
                    .flags(vk::GeometryFlagsKHR::OPAQUE)
            })
            .collect();
        let infos: Vec<vk::AccelerationStructureBuildGeometryInfoKHR> = self
            .pending
            .iter()
            .zip(&geoms)
            .map(|(p, geometry)| {
                vk::AccelerationStructureBuildGeometryInfoKHR::default()
                    .ty(vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL)
                    .flags(vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE)
                    .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
                    .dst_acceleration_structure(p.as_)
                    .geometries(std::slice::from_ref(geometry))
                    .scratch_data(vk::DeviceOrHostAddressKHR {
                        device_address: p.scratch_address,
                    })
            })
            .collect();
        let ranges: Vec<vk::AccelerationStructureBuildRangeInfoKHR> = self
            .pending
            .iter()
            .map(|p| {
                vk::AccelerationStructureBuildRangeInfoKHR::default()
                    .primitive_count(p.primitive_count)
            })
            .collect();
        let range_slices: Vec<&[vk::AccelerationStructureBuildRangeInfoKHR]> =
            ranges.iter().map(std::slice::from_ref).collect();
        unsafe {
            self.accel
                .cmd_build_acceleration_structures(cb, &infos, &range_slices);
        }
        let count = self.pending.len();
        let mut storage_bytes = 0u64;
        let mut scratch_bytes = 0u64;
        for p in self.pending.drain(..) {
            storage_bytes += p.storage.allocation_size();
            scratch_bytes += p.scratch.allocation_size();
            self.entries.insert(
                p.id,
                BlasEntry {
                    as_: p.as_,
                    storage: p.storage,
                    address: p.address,
                },
            );
            self.scratch_graveyard.push(p.scratch);
        }
        info!(
            "[asset] BLAS 构建命令已录: {count} 条（storage {:.2} MiB + scratch {:.2} MiB，一次 cmd_build_acceleration_structures），缓存 {} 条",
            storage_bytes as f64 / (1024.0 * 1024.0),
            scratch_bytes as f64 / (1024.0 * 1024.0),
            self.entries.len(),
        );
        count
    }

    /// 排销毁（资产退场/换内容）：
    /// - 已建成条目进停尸房，等 `drain` 的帧侧等待后拆；
    /// - 仍在 `pending` 队列、从未录进命令缓冲的条目直接销毁其 AS 与 storage/scratch，
    ///   防止资产热替换/退场时已作废的网格区间仍被后续帧录进构建命令。
    pub(crate) fn retire(&mut self, id: AssetId<Mesh>) -> bool {
        let (entry, cancelled) =
            retire_from_queues(&mut self.entries, &mut self.pending, &id, |p| &p.id);
        let mut removed = false;
        if let Some(entry) = entry {
            self.retired.push((entry.as_, entry.storage));
            self.generation += 1;
            removed = true;
        }
        let had_cancelled = !cancelled.is_empty();
        for pending in cancelled {
            // 未录制的 pending 从未被 GPU 引用：先拆 AS 再释放 storage 与 scratch。
            unsafe { self.accel.destroy_acceleration_structure(pending.as_, None) };
            drop(pending.storage);
            drop(pending.scratch);
            removed = true;
        }
        if had_cancelled {
            self.generation += 1;
        }
        removed
    }

    /// 停尸房排空：先等全部在飞帧（GPU 用完旧 AS/scratch），再拆 AS/buffer。
    /// scratch 不需要等上传票据（它只被本进程的构建命令读）。
    ///
    /// # Errors
    /// `wait` 失败（停尸房保留，下次重试）。
    pub(crate) fn drain(&mut self, wait: &mut dyn FnMut() -> Result<()>) -> Result<()> {
        if self.retired.is_empty() && self.scratch_graveyard.is_empty() {
            return Ok(());
        }
        wait()?;
        let retired = std::mem::take(&mut self.retired);
        let retired_count = retired.len();
        for (as_, storage) in retired {
            // 先销毁 AS 再释放它引用的 buffer（storage 随作用域 Drop）
            unsafe { self.accel.destroy_acceleration_structure(as_, None) };
            drop(storage);
        }
        let scratch_count = self.scratch_graveyard.len();
        self.scratch_graveyard.clear();
        if retired_count > 0 || scratch_count > 0 {
            debug!(
                "BLAS 停尸房排空: 拆 AS/storage {retired_count} 组，释放 scratch {scratch_count} 条（帧侧等待已过）"
            );
        }
        Ok(())
    }

    /// 已建成或本帧已排建的 BLAS 设备地址（`record_tlas` 先录 BLAS 构建再发屏障供 TLAS 消费）。
    #[must_use]
    pub(crate) fn address(&self, id: AssetId<Mesh>) -> Option<vk::DeviceAddress> {
        self.entries
            .get(&id)
            .map(|e| e.address)
            .or_else(|| self.pending.iter().find(|p| p.id == id).map(|p| p.address))
    }

    /// 建成/销毁计数：地址表按它判断要不要整表重写。
    #[must_use]
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub(crate) fn count(&self) -> usize {
        self.entries.len()
    }

    /// 当前驻留 BLAS 的 storage 字节（AS 本体，不含 scratch）。
    #[must_use]
    pub(crate) fn bytes(&self) -> u64 {
        self.entries
            .values()
            .map(|e| e.storage.allocation_size())
            .sum()
    }

    /// 待建条数（BRP 读数用）。
    #[must_use]
    pub(crate) fn pending_count(&self) -> usize {
        self.pending.len()
    }
}

impl Drop for BlasRegistry {
    fn drop(&mut self) {
        // 不等 GPU：退出时 teardown_vulkan 已先 device_wait_idle
        for (as_, storage) in self.retired.drain(..) {
            unsafe { self.accel.destroy_acceleration_structure(as_, None) };
            drop(storage);
        }
        for p in self.pending.drain(..) {
            unsafe { self.accel.destroy_acceleration_structure(p.as_, None) };
            drop(p.storage);
            drop(p.scratch);
        }
        for (_, entry) in self.entries.drain() {
            unsafe { self.accel.destroy_acceleration_structure(entry.as_, None) };
            drop(entry.storage);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::retire_from_queues;

    /// 退场必须同时清理已建成条目与尚未录制的 pending 条目，避免作废网格区间残留。
    #[test]
    fn retire_removes_built_and_pending_entries_cleanly() {
        let mut entries: HashMap<u32, &'static str> = HashMap::from([(1, "built_a"), (2, "built_b")]);
        let mut pending: Vec<(u32, &'static str)> = vec![(3, "pending_c"), (4, "pending_d")];

        // 仅在 pending 中的资产：必须被摘除取消，不影响其它条目
        let (built, cancelled) = retire_from_queues(&mut entries, &mut pending, &3, |p| &p.0);
        assert!(built.is_none());
        assert_eq!(cancelled, vec![(3, "pending_c")]);
        assert_eq!(pending, vec![(4, "pending_d")]);
        assert_eq!(entries.len(), 2);

        // 仅在 entries 中的资产：摘除进 retired 队列，pending 不动
        let (built, cancelled) = retire_from_queues(&mut entries, &mut pending, &1, |p| &p.0);
        assert_eq!(built, Some("built_a"));
        assert!(cancelled.is_empty());
        assert!(!entries.contains_key(&1));
        assert_eq!(pending.len(), 1);

        // 同时出现（异常双态）时两侧都彻底清掉
        pending.push((2, "stale_pending_b"));
        let (built, cancelled) = retire_from_queues(&mut entries, &mut pending, &2, |p| &p.0);
        assert_eq!(built, Some("built_b"));
        assert_eq!(cancelled, vec![(2, "stale_pending_b")]);
        assert!(entries.is_empty());

        // 不存在的身份返回空
        let (built, cancelled) = retire_from_queues(&mut entries, &mut pending, &99, |p| &p.0);
        assert!(built.is_none());
        assert!(cancelled.is_empty());
    }
}
