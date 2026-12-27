//! 表面缓存常驻表契约、布局常量、计数器槽位与元数据结构（与 `table.rs` 实体分离）。

use ash::{vk, Device};

use ash_render_core::error::Result;
use ash_render_core::core::binding::set_layout::{
    stages, BindingDesc, DescKind, SetLayout, SetLayoutDesc,
};
use ash_render_core::resident::tables::light_record::LIGHT_RECORD_SIZE;
use ash_render_core::{core::device::context::Context, core::device::context::MAX_FRAMES_IN_FLIGHT};

use crate::gi::config::GI_PARAM_RANGES;
use super::uniforms::{
    GI_UBO_SIZE, PATCH_GEOMETRY_SIZE, PATCH_IRRADIANCE_SIZE, PATCH_STATISTICS_SIZE,
};

const GI_STAGES: vk::ShaderStageFlags = stages(&[
    vk::ShaderStageFlags::COMPUTE,
    vk::ShaderStageFlags::FRAGMENT,
    vk::ShaderStageFlags::VERTEX,
]);

/// GI 描述符集：b0..b20 覆盖 cell 双表、patch 几何/辐照度/统计/反向指针、ring/计数/UBO、
/// 光源/自发光/bounce 请求、滤波表、分块计划表、增量脏球、紧凑活跃表、Indirect 参数与自发光功率 CDF。
pub(crate) static GI_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "gi",
    &[
        BindingDesc::new(0, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(1, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(2, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(3, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(4, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(5, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(6, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(7, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(8, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(9, DescKind::UniformBuffer, GI_STAGES),
        BindingDesc::new(10, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(11, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(12, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(13, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(14, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(15, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(16, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(17, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(18, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(19, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(20, DescKind::StorageBuffer, GI_STAGES),
    ],
);

pub const RING_CONFIG_WORDS: usize = 12;
pub const RING_CONFIG_SIZE: u64 = RING_CONFIG_WORDS as u64 * 4;
pub const GI_COUNTER_WORDS: usize = 24;
pub const GI_COUNTERS_SIZE: u64 = GI_COUNTER_WORDS as u64 * 4;
pub const GI_DISPATCH_ARGS_WORDS: usize = 16;
pub const GI_DISPATCH_ARGS_SIZE: u64 = GI_DISPATCH_ARGS_WORDS as u64 * 4;
pub const GI_EMISSIVE_META_WORDS: usize = 4;
pub const GI_EMISSIVE_META_SIZE: u64 = GI_EMISSIVE_META_WORDS as u64 * 4;
pub const GI_EMISSIVE_META_OFFSET: u64 = 12 * 4;
/// 每帧末异步回读环字节数：`ring`（48B）+ `counters`（96B）+ `emissive_meta`（16B）= 160B。
pub const STATS_READBACK_SIZE: u64 = RING_CONFIG_SIZE + GI_COUNTERS_SIZE + GI_EMISSIVE_META_SIZE;

pub const GI_LIGHT_CAPACITY: u32 = 256;
const _: () = assert!(
    GI_LIGHT_CAPACITY == ash_render_core::resident::tables::light_record::LIGHT_STORE_CAPACITY,
    "光源紧凑表容量必须与 cluster 侧光源常驻表一致"
);
pub const GI_LIGHT_SAMPLE_CAPACITY: u32 = 256;
pub const GI_LIGHT_SAMPLE_SIZE: u64 = 64;
const _: () = assert!(GI_LIGHT_SAMPLE_SIZE == LIGHT_RECORD_SIZE);
const _: () = assert!(
    *GI_PARAM_RANGES.light_samples.end() == GI_LIGHT_SAMPLE_CAPACITY,
    "GI_PARAM_RANGES.light_samples 上限必须与光源采样缓冲容量一致"
);

pub const GI_EMISSIVE_CAPACITY: u32 = 131_072;
pub const GI_EMISSIVE_CHUNK_CAPACITY: u32 = 131_072;
pub const GI_EMISSIVE_CHUNK_SIZE: u64 = 16;
/// 自发光功率两级前缀和每块元素数（256 线程 × 2 元素 = 512）与块数（256 块覆盖 131,072 条）。
pub const GI_EMISSIVE_CDF_BLOCK_ELEMS: u32 = 512;
pub const GI_EMISSIVE_CDF_BLOCK_COUNT: u32 = GI_EMISSIVE_CAPACITY / GI_EMISSIVE_CDF_BLOCK_ELEMS;
const _: () = assert!(
    GI_EMISSIVE_CAPACITY.is_multiple_of(GI_EMISSIVE_CDF_BLOCK_ELEMS)
        && GI_EMISSIVE_CDF_BLOCK_COUNT == 256,
    "两级前缀和要求容量整除 512 且块数恰好 256（供单 workgroup 扫描块和）"
);
/// 总功率末尾槽相对 `emissive_cdf` 起点的字节偏移（与 WGSL `GI_EMISSIVE_CDF_TOTAL_INDEX` 同值）。
pub const GI_EMISSIVE_CDF_TOTAL_OFFSET: u64 =
    (GI_EMISSIVE_CAPACITY + GI_EMISSIVE_CDF_BLOCK_COUNT) as u64 * 4;
/// `emissive_cdf` 缓冲总字节数（131,072 前缀和 + 256 块和 + 4 尾槽 = 525,328 B）。
pub const GI_EMISSIVE_CDF_SIZE: u64 =
    (GI_EMISSIVE_CAPACITY + GI_EMISSIVE_CDF_BLOCK_COUNT + 4) as u64 * 4;
pub const GI_PATCH_DIRTY_CAPACITY: u32 = 12;
pub const GI_PATCH_DIRTY_SIZE: u64 = 16;
pub const GI_EMISSIVE_TRIANGLE_SIZE: u64 = 64;
pub const GI_BOUNCE_REQUEST_CAPACITY: u32 = 4096;
pub const GI_BOUNCE_REQUEST_SIZE: u64 = 48;

pub const RING_FLIP: usize = 0;
pub const RING_ACTIVE: usize = 1;
pub const RING_WATERMARK: usize = 2;
pub const RING_CONFIGS: usize = 4;

pub const COUNTER_ALLOC: usize = 0;
pub const COUNTER_FAILED: usize = 1;
pub const COUNTER_FREED: usize = 2;
pub const COUNTER_DEFRAG_MOVED: usize = 3;
pub const COUNTER_VIEW_HOLES: usize = 4;
pub const COUNTER_VIEW_DEVIATION: usize = 5;
pub const COUNTER_VIEW_COVERED: usize = 6;
pub const COUNTER_SEED_ACCEPT: usize = 7;
pub const COUNTER_EST_BOUNCE_HITS: usize = 8;
pub const COUNTER_EST_RAYS: usize = 9;
pub const COUNTER_EST_HITS: usize = 10;
pub const COUNTER_EST_BOUNCE_REQUESTS: usize = 11;
pub const COUNTER_EST_PATCHES: usize = 12;
pub const COUNTER_EST_SAMPLES: usize = 13;
pub const COUNTER_EST_BOUNCE_MISSES: usize = 15;
pub const COUNTER_STAT_ACTIVE: usize = 16;
pub const COUNTER_STAT_CONVERGED: usize = 17;
pub const COUNTER_STAT_ESTIMATED: usize = 18;
pub const COUNTER_STAT_VARIANCE_Q10: usize = 19;
/// 相机上半球纯几何天空开放度探针：逃逸到天空的射线数与总射线数。
pub const COUNTER_SKY_OPEN_HITS: usize = 20;
pub const COUNTER_SKY_OPEN_TOTAL: usize = 21;

pub(super) const fn patch_table_bytes(capacity: u64) -> u64 {
    capacity * (PATCH_GEOMETRY_SIZE + PATCH_IRRADIANCE_SIZE * 4 + PATCH_STATISTICS_SIZE + 4)
}

pub(super) const fn misc_table_bytes(capacity: u64) -> u64 {
    let persistent = RING_CONFIG_SIZE
        + GI_DISPATCH_ARGS_SIZE
        + capacity * 4
        + GI_EMISSIVE_CAPACITY as u64 * GI_EMISSIVE_TRIANGLE_SIZE
        + GI_EMISSIVE_CHUNK_CAPACITY as u64 * GI_EMISSIVE_CHUNK_SIZE
        + GI_EMISSIVE_CDF_SIZE;
    let per_frame = GI_COUNTERS_SIZE
        + GI_UBO_SIZE
        + GI_LIGHT_CAPACITY as u64 * LIGHT_RECORD_SIZE
        + GI_LIGHT_SAMPLE_CAPACITY as u64 * GI_LIGHT_SAMPLE_SIZE
        + GI_PATCH_DIRTY_CAPACITY as u64 * GI_PATCH_DIRTY_SIZE
        + GI_BOUNCE_REQUEST_CAPACITY as u64 * GI_BOUNCE_REQUEST_SIZE
        + STATS_READBACK_SIZE;
    persistent + per_frame * MAX_FRAMES_IN_FLIGHT as u64
}

/// 最近一次实际提交的 GI 帧信息（用于探针对账）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubmittedGiFrame {
    pub slot: usize,
    pub frame_index: u32,
    pub normal_source: u32,
    pub has_estimation: bool,
    pub has_scgi: bool,
    pub extent: [u32; 2],
}

pub(super) fn gi_frame_after_submission(
    frame: SubmittedGiFrame,
    has_gi: bool,
) -> Option<SubmittedGiFrame> {
    has_gi.then_some(frame)
}

/// 显存读数（BRP 出账）。
#[derive(Clone, Copy, Debug, Default)]
pub struct SurfaceCacheMemory {
    pub cell_bytes: u64,
    pub patch_bytes: u64,
    pub misc_bytes: u64,
}

impl SurfaceCacheMemory {
    #[must_use]
    pub fn total(&self) -> u64 {
        self.cell_bytes + self.patch_bytes + self.misc_bytes
    }
}

/// 自发光表重建模式累计读数。
#[derive(Clone, Copy, Debug, Default)]
pub struct GiEmissiveBuildStat {
    pub incremental: bool,
    pub changed: u32,
    pub full_frames: u64,
    pub incremental_frames: u64,
}

impl GiEmissiveBuildStat {
    pub fn note(&mut self, changed: u32) {
        self.incremental = changed > 0;
        self.changed = changed;
        if changed > 0 {
            self.incremental_frames += 1;
        } else {
            self.full_frames += 1;
        }
    }
}

/// GI 描述符集布局持有者（进程级，表重建不换布局）。
pub struct GiSetLayout {
    device: Device,
    layout: vk::DescriptorSetLayout,
}

impl GiSetLayout {
    pub fn new(ctx: &Context) -> Result<Self> {
        Ok(Self {
            device: ctx.device.clone(),
            layout: GI_SET_DESC.create(&ctx.device)?,
        })
    }

    #[must_use]
    pub fn raw(&self) -> vk::DescriptorSetLayout {
        self.layout
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        SetLayout::new(&GI_SET_DESC, self.layout)
    }
}

impl Drop for GiSetLayout {
    fn drop(&mut self) {
        unsafe { self.device.destroy_descriptor_set_layout(self.layout, None) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gi::config::SurfaceCacheConfig;

    #[test]
    fn submitted_gi_marker_tracks_actual_graphics_submission() {
        let frame = SubmittedGiFrame {
            slot: 0,
            frame_index: 12,
            normal_source: 0,
            has_estimation: true,
            has_scgi: true,
            extent: [1600, 900],
        };
        assert_eq!(gi_frame_after_submission(frame, true), Some(frame));
        assert_eq!(gi_frame_after_submission(frame, false), None);
    }

    #[test]
    fn aggregate_memory_counts_filtered_tables_once() {
        let config = SurfaceCacheConfig {
            voxel_min: 0.5,
            res: 32,
            cascades: 4,
            capacity: 65_536,
        };
        let memory = SurfaceCacheMemory {
            cell_bytes: config.cell_count() * 4 * 2,
            patch_bytes: patch_table_bytes(u64::from(config.capacity)),
            misc_bytes: misc_table_bytes(u64::from(config.capacity)),
        };
        assert_eq!(memory.cell_bytes, 16_777_216);
        assert_eq!(memory.patch_bytes, 22_282_240);
        assert_eq!(memory.misc_bytes, misc_table_bytes(65_536));
        assert_eq!(
            memory.total(),
            memory.cell_bytes + memory.patch_bytes + memory.misc_bytes
        );
    }
}
