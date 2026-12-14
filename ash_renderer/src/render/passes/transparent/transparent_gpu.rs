//! 透明前向层运行时自治包：收拢 `TransparentPipeline` + `TransparentPasses` +
//! `TransparentTargets`，统一两阶段初始化、帧槽计数清零、帧备料（含自报追踪）与排序回读。

use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{SetLayout, SetLayouts};
use crate::render::core::device::context::Context;
use crate::render::core::port_error::{
    port_internal, port_read_buffer, port_res, port_res_mut, port_u32_at, port_words, PortError,
};
use crate::render::stats::frame_trace::Prepared;

use super::transparent_passes::TransparentPasses;
use super::transparent_pipeline::TransparentPipeline;
use super::transparent_targets::{TransparentTargets, TRANSPARENT_CAPACITY};
use super::TransparentFrame;

/// 透明层初始化阶段 A 产物：建透明命令/键环并交出 set 布局。
pub struct TransparentStage {
    targets: TransparentTargets,
}

impl TransparentStage {
    pub fn new(ctx: &Context) -> Result<Self> {
        Ok(Self {
            targets: TransparentTargets::new(ctx)?,
        })
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        self.targets.set_layout()
    }

    pub fn finish(self, ctx: &Context, set_layouts: &SetLayouts) -> Result<TransparentGpu> {
        let pipeline = TransparentPipeline::new(ctx, set_layouts)?;
        let passes = TransparentPasses::new(ctx, set_layouts)?;
        Ok(TransparentGpu {
            pipeline,
            passes,
            targets: self.targets,
        })
    }
}

/// 透明层自治 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆前向与三条 compute 管线，再拆透明命令目标。
#[derive(Resource)]
pub struct TransparentGpu {
    pipeline: TransparentPipeline,
    passes: TransparentPasses,
    targets: TransparentTargets,
}

impl TransparentGpu {
    /// 清零本帧槽透明行计数（collect pass 从 0 原子累加）。
    pub fn clear_slot_count(&mut self, slot: usize) -> Result<()> {
        self.targets.count(slot).write(0, &0u32.to_le_bytes())
    }

    /// 备料本帧透明层录制束；空场自报 `AutoSkipped("空场")`。
    pub fn prepare(&self, slot: usize, count: u32) -> Result<Prepared<TransparentFrame>> {
        if count == 0 {
            return Ok(Prepared::skipped("空场"));
        }
        Ok(Prepared::recorded(TransparentFrame {
            transparent_set: self.targets.frame_set(slot),
            collect: Some(self.passes.collect(count)?),
            gather: Some(self.passes.gather(count)),
            sort: self.passes.sort_plan(),
            pipeline: self.pipeline.rec(),
            t_commands: self.targets.command_buffer(slot),
            t_keys: self.targets.key_buffer(slot),
            command_count: count,
        }))
    }

    pub(crate) fn targets(&self) -> &TransparentTargets {
        &self.targets
    }

    pub(crate) fn targets_mut(&mut self) -> &mut TransparentTargets {
        &mut self.targets
    }
}

/// 透明排序回读快照（纯数据，供协议层与 `InstanceLedger` 对账）。
pub struct TransparentSortSnapshot {
    pub capacity: usize,
    pub gpu_indices: Vec<u32>,
    pub gpu_keys: Vec<f32>,
}

/// 读取槽 0 透明行计数（供 `cluster_census` 使用）。
pub(crate) fn read_transparent_row_count(world: &mut bevy::prelude::World) -> Result<u32, PortError> {
    let mut gpu = port_res_mut::<TransparentGpu>(world)?;
    let bytes = port_read_buffer(gpu.targets_mut().count(0), 4, "透明行计数读失败")?;
    port_u32_at(&bytes, 0)
}

/// 回读槽 0 GPU 排序后的透明实例索引与深度键（供 `transparent_sort_check` 使用）。
pub fn read_transparent_sort_snapshot(
    world: &bevy::prelude::World,
) -> Result<TransparentSortSnapshot, PortError> {
    let capacity = TRANSPARENT_CAPACITY as usize;
    let mut indices_bytes = vec![0u8; capacity * 4];
    let mut keys_bytes = vec![0u8; capacity * 4];
    let gpu = port_res::<TransparentGpu>(world)?;
    let ctx = port_res::<Context>(world)?;
    gpu.targets()
        .readback_sort(ctx, 0, &mut indices_bytes, &mut keys_bytes)
        .map_err(port_internal("透明排序回读失败"))?;
    let gpu_indices = port_words(&indices_bytes);
    let gpu_keys = port_words(&keys_bytes)
        .into_iter()
        .map(f32::from_bits)
        .collect();
    Ok(TransparentSortSnapshot {
        capacity,
        gpu_indices,
        gpu_keys,
    })
}
