//! 光源分簇表（`LightClusterTable`）：b0 均匀数据 / b1 光源常驻存储 / b2 显存每格列表 /
//! b3 显存每格计数（`DeviceStorage`，消除每帧 PCIe 写；低频 BRP `cluster_census` 经
//! `one_shot_readback` 同步安全回读）。

use ash::{vk, Device};
use bevy::log::{debug, info};

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{
    stages, BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use crate::render::core::binding::storage_sets;
use crate::render::core::binding::table::Table;
use crate::render::core::device::buffer::{BufferRole, FrameRings, GpuBuffer};
use crate::render::core::device::one_shot_readback::readback_buffer;
use crate::render::resident::tables::light_record::LightRecord;
use crate::render::{core::device::context::Context, core::device::context::MAX_FRAMES_IN_FLIGHT};

use super::super::config::{
    cluster_grid, ClusterGrid, CLUSTER_RECORD_SIZE, CLUSTER_TILE_SIZE, CLUSTER_UNIFORM_SIZE,
    MAX_PER_CLUSTER,
};
use super::light_store::LightStore;

const CS_FS: vk::ShaderStageFlags = stages(&[
    vk::ShaderStageFlags::COMPUTE,
    vk::ShaderStageFlags::FRAGMENT,
]);

/// 光源分簇集：b0 均匀数据 / b1 光源常驻表 / b2 每格列表 / b3 每格计数。
pub(crate) static LIGHT_CLUSTER_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "light_clusters",
    &[
        BindingDesc::new(0, DescKind::StorageBuffer, CS_FS),
        BindingDesc::new(1, DescKind::StorageBuffer, CS_FS),
        BindingDesc::new(2, DescKind::StorageBuffer, CS_FS),
        BindingDesc::new(3, DescKind::StorageBuffer, CS_FS),
    ],
);

/// 光源分簇表，每帧槽一份。set 布局：b0 均匀数据 / b1 光源常驻存储 / b2 每格列表 / b3 每格计数。
/// `cluster_build` 写，合成与透明前向读，透明收集只读 b0；`GI` 只读 `lights` 转发方法。
pub struct LightClusterTable {
    device: Device,
    extent: vk::Extent2D,
    grid: ClusterGrid,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    /// 每帧槽一个，resize 时随列表一起重建。
    sets: Vec<vk::DescriptorSet>,
    uniforms: FrameRings,
    /// 每格光源列表（`DEVICE_LOCAL` 显存）。
    lists: FrameRings,
    /// 每格光源数（`DEVICE_LOCAL` 显存，低频 BRP 经 `one_shot_readback` 读回）。
    counts: FrameRings,
    /// 光源常驻存储（b1）：与网格尺寸无关，resize 时不重建，随本表一起 Drop。
    lights: LightStore,
}

impl Table for LightClusterTable {
    const DESC: &'static SetLayoutDesc = &LIGHT_CLUSTER_SET_DESC;
}

impl LightClusterTable {
    /// 建到一半失败时，已建的部分由 Drop 回收。
    ///
    /// # Errors
    /// buffer 创建/内存分配/描述符对象创建失败。
    pub fn new(ctx: &Context, extent: vk::Extent2D) -> Result<Self> {
        let grid = cluster_grid(extent);
        let set_layout = LIGHT_CLUSTER_SET_DESC.create(&ctx.device)?;
        let lights = match LightStore::new(ctx, ctx.memory_contract()) {
            Ok(l) => l,
            Err(e) => {
                unsafe { ctx.device.destroy_descriptor_set_layout(set_layout, None) };
                return Err(e);
            }
        };
        let (uniforms, lists, counts, pool, sets) =
            match Self::create_resources(ctx, set_layout, &grid, &lights) {
                Ok(res) => res,
                Err(e) => {
                    unsafe { ctx.device.destroy_descriptor_set_layout(set_layout, None) };
                    return Err(e);
                }
            };
        let this = Self {
            device: ctx.device.clone(),
            extent,
            grid,
            set_layout,
            pool,
            sets,
            uniforms,
            lists,
            counts,
            lights,
        };
        info!(
            "光源分簇资源就绪: cluster 网格 {}×{}×{}（{} clusters，tile {CLUSTER_TILE_SIZE}px）\
             × {} 帧槽；光源 = 常驻灯表(b1 绑定)、lists/counts 均驻留 DEVICE_LOCAL、单 cluster 上限 {MAX_PER_CLUSTER}",
            this.grid.tiles_x,
            this.grid.tiles_y,
            this.grid.slices,
            this.grid.cluster_count(),
            this.sets.len(),
        );
        Ok(this)
    }

    fn create_resources(
        ctx: &Context,
        set_layout: vk::DescriptorSetLayout,
        grid: &ClusterGrid,
        lights: &LightStore,
    ) -> Result<(
        FrameRings,
        FrameRings,
        FrameRings,
        vk::DescriptorPool,
        Vec<vk::DescriptorSet>,
    )> {
        let sharing = ctx.sharing_families();
        let clusters = u64::from(grid.cluster_count());
        let uniforms = FrameRings::with_families(
            &ctx.device,
            ctx.memory_contract(),
            CLUSTER_UNIFORM_SIZE as u64,
            BufferRole::Storage,
            &sharing,
        )?;
        let lists = FrameRings::with_families(
            &ctx.device,
            ctx.memory_contract(),
            clusters * CLUSTER_RECORD_SIZE as u64,
            BufferRole::DeviceStorage,
            &sharing,
        )?;
        let counts = FrameRings::with_families(
            &ctx.device,
            ctx.memory_contract(),
            clusters * 4,
            BufferRole::DeviceStorage,
            &sharing,
        )?;
        let mut slots = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT);
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            slots.push([
                uniforms.slot(slot).buffer(),
                lights.ring_buffer(slot),
                lists.slot(slot).buffer(),
                counts.slot(slot).buffer(),
            ]);
        }
        let (pool, sets) = unsafe {
            storage_sets::create_sets(&ctx.device, &LIGHT_CLUSTER_SET_DESC, set_layout, &slots)
        }?;
        Ok((uniforms, lists, counts, pool, sets))
    }

    #[must_use]
    pub fn grid(&self) -> ClusterGrid {
        self.grid
    }

    /// 当前网格对应的渲染尺寸（BRP 对照用）。
    pub fn extent(&self) -> vk::Extent2D {
        self.extent
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        SetLayout::new(&LIGHT_CLUSTER_SET_DESC, self.set_layout)
    }

    #[must_use]
    pub fn frame_set(&self, slot: usize) -> DescSet {
        DescSet::new(Self::DESC, self.sets[slot % self.sets.len()])
    }

    /// 第 `slot` 帧槽的均匀数据，CPU 每帧写。
    #[must_use]
    pub fn uniform(&mut self, slot: usize) -> &mut GpuBuffer {
        self.uniforms.slot_mut(slot)
    }

    /// 低频 BRP 诊断回读第 `slot` 帧槽的每格光源计数（经 `one_shot_readback` 队列排空同步拷回）。
    ///
    /// # Errors
    /// 回读提交或映射失败。
    pub fn readback_counts(&self, ctx: &Context, slot: usize) -> Result<Vec<u32>> {
        let count = self.grid.cluster_count() as usize;
        let mut bytes = vec![0u8; count * 4];
        readback_buffer(ctx, self.counts.raw(slot), &mut bytes)?;
        Ok(bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect())
    }

    /// 分配一盏灯：返回稳定槽号（跨帧不变）。转发到内部 `lights`。
    ///
    /// # Errors
    /// 容量耗尽。
    pub fn spawn_light(&mut self, record: LightRecord) -> Result<u32> {
        self.lights.spawn(record)
    }

    /// 原位更新一盏灯（槽号不变，cluster 列表里的引用保持有效）。
    ///
    /// # Errors
    /// 槽号越界或槽位为空。
    pub fn update_light(&mut self, slot: u32, record: LightRecord) -> Result<()> {
        self.lights.update(slot, record)
    }

    /// 回收一盏灯：立即归还可复用，两个帧槽里的旧内容由脏行账改写成死灯。
    ///
    /// # Errors
    /// 槽号越界或槽位已空。
    pub fn remove_light(&mut self, slot: u32) -> Result<()> {
        self.lights.remove(slot)
    }

    /// 按槽号取 CPU 侧镜像；空槽 `None`。转发到内部 `lights`，供 GI 拼紧凑表。
    #[must_use]
    pub fn light_record(&self, slot: u32) -> Option<LightRecord> {
        self.lights.record(slot)
    }

    /// cluster uniform 的 `light_count`：表遍历上界（用过的最大槽号 + 1，含空槽）。
    #[must_use]
    pub fn light_count(&self) -> u32 {
        self.lights.light_count()
    }

    /// 在用的光源槽号列表（BRP 与 GI 读数）。
    #[must_use]
    pub fn active_light_slots(&self) -> Vec<u32> {
        self.lights.active_slots()
    }

    /// 把光源脏行写进第 `slot` 帧槽，须在 `wait_for_slot` 之后调用。
    ///
    /// # Errors
    /// buffer 写入失败。
    pub fn write_light_dirty(&mut self, slot: usize) -> Result<()> {
        self.lights.write_dirty(slot)
    }

    /// 待写的光源脏行数（灯没变化时应为 0）。
    #[must_use]
    pub fn light_dirty_count(&self) -> usize {
        self.lights.dirty_count()
    }

    /// 光源脏行累计写入次数。
    #[must_use]
    pub fn light_dirty_writes_total(&self) -> u64 {
        self.lights.dirty_writes_total()
    }

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下按新网格重建分簇表。
    pub fn rebuild_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        if self.extent == extent {
            return Ok(());
        }
        self.release_sets();
        let new_grid = cluster_grid(extent);
        let (uniforms, lists, counts, pool, sets) =
            Self::create_resources(ctx, self.set_layout, &new_grid, &self.lights)?;
        self.grid = new_grid;
        self.uniforms = uniforms;
        self.lists = lists;
        self.counts = counts;
        self.pool = pool;
        self.sets = sets;
        self.extent = extent;
        debug!(
            "光源分簇资源随 swapchain 重建: cluster 网格 {}×{}×{}（{} clusters）",
            self.grid.tiles_x,
            self.grid.tiles_y,
            self.grid.slices,
            self.grid.cluster_count(),
        );
        Ok(())
    }

    /// 尺寸没变直接返回；变了先等 GPU 空闲，再按新网格重建 buffer 和描述符集。
    ///
    /// # Errors
    /// 等待排空或新 buffer/描述符创建失败。
    pub fn rebuild(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        if self.extent == extent {
            return Ok(());
        }
        unsafe { ctx.device.device_wait_idle() }?;
        self.rebuild_idle(ctx, extent)
    }

    fn release_sets(&mut self) {
        if self.pool != vk::DescriptorPool::null() {
            unsafe { self.device.destroy_descriptor_pool(self.pool, None) };
            self.pool = vk::DescriptorPool::null();
        }
        self.sets.clear();
    }
}

impl Drop for LightClusterTable {
    fn drop(&mut self) {
        self.release_sets();
        if self.set_layout != vk::DescriptorSetLayout::null() {
            unsafe {
                self.device
                    .destroy_descriptor_set_layout(self.set_layout, None)
            };
        }
    }
}
