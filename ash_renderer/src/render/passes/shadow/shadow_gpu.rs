//! 级联阴影运行时自治包：收拢 `ShadowPipeline` + `ShadowBuildPass` + `ScreenShadowPass` + `ShadowTargets`，
//! 统一两阶段初始化与拆除顺序。

use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{DescSet, SetLayout, SetLayouts};
use crate::render::core::device::context::Context;

use super::passes::{
    ScreenShadowPass, ShadowBuildPass, ShadowCacheState, ShadowCacheStats, ShadowPipeline,
    ShadowScheduleDecision, ShadowScheduleInput,
};
use super::resources::ShadowTargets;

/// 阴影初始化阶段 A 产物：建 5 层深度数组/UBO/命令环/屏幕遮罩并交出两份 set 布局。
pub struct ShadowStage {
    targets: ShadowTargets,
}

impl ShadowStage {
    pub fn new(ctx: &Context, extent: vk::Extent2D) -> Result<Self> {
        Ok(Self {
            targets: ShadowTargets::new(ctx, extent)?,
        })
    }

    #[must_use]
    pub fn layouts(&self) -> [SetLayout; 2] {
        [self.targets.set_layout(), self.targets.mask_set_layout()]
    }

    pub fn finish(self, ctx: &Context, set_layouts: &SetLayouts) -> Result<ShadowGpu> {
        let depth_format = self.targets.depth_format();
        let pipeline = ShadowPipeline::new(ctx, set_layouts, depth_format)?;
        let build_pass = ShadowBuildPass::new(ctx, set_layouts)?;
        let screen_pass = ScreenShadowPass::new(ctx, set_layouts)?;
        Ok(ShadowGpu {
            pipeline,
            build_pass,
            screen_pass,
            targets: self.targets,
            cache: ShadowCacheState::default(),
            frame_index: 0,
        })
    }
}

/// 级联阴影自治 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆三条管线，再拆 `targets`。
#[derive(Resource)]
pub struct ShadowGpu {
    pipeline: ShadowPipeline,
    build_pass: ShadowBuildPass,
    screen_pass: ScreenShadowPass,
    targets: ShadowTargets,
    cache: ShadowCacheState,
    frame_index: u32,
}

impl ShadowGpu {
    /// 指定帧槽的阴影描述符集。
    #[must_use]
    pub fn frame_set(&self, slot: usize) -> DescSet {
        self.targets.frame_set(slot)
    }

    /// 窗口 resize 时重建屏幕阴影遮罩目标族（幂等）。
    pub fn resize(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.targets.ensure_screen_extent(ctx, extent)
    }

    /// 确保深度数组分辨率与屏幕遮罩尺寸对齐当前质量档位与窗口尺寸；深度数组重建时自动清空级联缓存。
    pub fn ensure_targets(
        &mut self,
        ctx: &Context,
        extent: vk::Extent2D,
        map_size: u32,
    ) -> Result<()> {
        self.targets.ensure_screen_extent(ctx, extent)?;
        if self.targets.ensure_map_size(ctx, map_size)? {
            self.cache.invalidate();
        }
        Ok(())
    }

    /// 推进阴影缓存调度状态机，返回本帧脏级联掩码与有效级联拟合。
    pub fn schedule(&mut self, input: &ShadowScheduleInput<'_>) -> ShadowScheduleDecision {
        self.frame_index = self.frame_index.wrapping_add(1);
        self.cache.schedule(input)
    }

    #[must_use]
    pub fn frame_index(&self) -> u32 {
        self.frame_index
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
    ) -> (
        &mut ShadowTargets,
        &ShadowPipeline,
        &ShadowBuildPass,
        &ScreenShadowPass,
    ) {
        (
            &mut self.targets,
            &self.pipeline,
            &self.build_pass,
            &self.screen_pass,
        )
    }

    pub(crate) fn targets_mut(&mut self) -> &mut ShadowTargets {
        &mut self.targets
    }

    pub(crate) fn targets(&self) -> &ShadowTargets {
        &self.targets
    }
}
