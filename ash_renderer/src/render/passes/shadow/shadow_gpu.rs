//! 级联阴影运行时自治包：收拢 `ShadowPipeline` + `ShadowBuildPass` + `ShadowTargets`，
//! 统一两阶段初始化与拆除顺序。

use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{DescSet, SetLayout, SetLayouts};
use crate::render::core::device::context::Context;

use super::passes::{
    ShadowBuildPass, ShadowCacheState, ShadowCacheStats, ShadowPipeline, ShadowScheduleDecision,
    ShadowScheduleInput,
};
use super::resources::ShadowTargets;

/// 阴影初始化阶段 A 产物：建四级联深度图/UBO/命令环并交出 set 布局。
pub struct ShadowStage {
    targets: ShadowTargets,
}

impl ShadowStage {
    pub fn new(ctx: &Context) -> Result<Self> {
        Ok(Self {
            targets: ShadowTargets::new(ctx)?,
        })
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        self.targets.set_layout()
    }

    pub fn finish(self, ctx: &Context, set_layouts: &SetLayouts) -> Result<ShadowGpu> {
        let pipeline = ShadowPipeline::new(ctx, set_layouts)?;
        let build_pass = ShadowBuildPass::new(ctx, set_layouts)?;
        Ok(ShadowGpu {
            pipeline,
            build_pass,
            targets: self.targets,
            cache: ShadowCacheState::default(),
        })
    }
}

/// 级联阴影自治 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆管线与命令组装 compute，再拆 `targets`。
#[derive(Resource)]
pub struct ShadowGpu {
    pipeline: ShadowPipeline,
    build_pass: ShadowBuildPass,
    targets: ShadowTargets,
    cache: ShadowCacheState,
}

impl ShadowGpu {
    /// 指定帧槽的阴影描述符集。
    #[must_use]
    pub fn frame_set(&self, slot: usize) -> DescSet {
        self.targets.frame_set(slot)
    }

    /// 推进阴影缓存调度状态机，返回本帧脏级联掩码与有效级联拟合。
    pub fn schedule(&mut self, input: &ShadowScheduleInput<'_>) -> ShadowScheduleDecision {
        self.cache.schedule(input)
    }

    /// 主动清空级联缓存。
    pub fn invalidate_cache(&mut self) {
        self.cache.invalidate();
    }

    /// 缓存命中与跳过统计快照。
    #[must_use]
    pub fn cache_stats(&self) -> ShadowCacheStats {
        self.cache.stats()
    }

    /// 帧备料期内部拆字段可变借用。
    pub(crate) fn prepare_parts_mut(
        &mut self,
    ) -> (&mut ShadowTargets, &ShadowPipeline, &ShadowBuildPass) {
        (&mut self.targets, &self.pipeline, &self.build_pass)
    }

    pub(crate) fn targets_mut(&mut self) -> &mut ShadowTargets {
        &mut self.targets
    }

    pub(super) fn targets(&self) -> &ShadowTargets {
        &self.targets
    }
}
