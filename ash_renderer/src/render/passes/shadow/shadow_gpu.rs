//! 级联阴影运行时自治包：收拢 `ShadowPipeline` + `ShadowBuildPass` + `ScreenShadowPass` + `ShadowTargets`，
//! 统一两阶段初始化、拆除顺序与 UI 诊断快照。

use std::collections::HashSet;

use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{DescSet, SetLayout, SetLayouts};
use crate::render::core::binding::shader_overrides::ShaderOverrides;
use crate::render::core::device::context::Context;

use super::config::SHADOW_CASCADES;
use super::passes::{
    ScreenShadowPass, ShadowBuildPass, ShadowCacheState, ShadowCacheStats, ShadowPipeline,
    ShadowScheduleDecision, ShadowScheduleInput,
};
use super::resources::ShadowTargets;

/// egui「阴影」页消费的只读运行时诊断快照（零 GPU 句柄，与 BRP `shadow_stats` 同源）。
#[derive(Clone, Copy, Debug)]
pub struct ShadowUiSnapshot {
    pub map_size: u32,
    pub depth_format: &'static str,
    pub depth_vram_bytes: u64,
    pub rt_supported: bool,
    pub rt_active: bool,
    pub cache: ShadowCacheStats,
    pub splits: [f32; SHADOW_CASCADES],
    pub texel_world: [f32; SHADOW_CASCADES],
}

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

    pub fn finish(
        self,
        ctx: &Context,
        set_layouts: &SetLayouts,
        ray_tracing_available: bool,
    ) -> Result<ShadowGpu> {
        let depth_format = self.targets.depth_format();
        let pipeline = ShadowPipeline::new(ctx, set_layouts, depth_format)?;
        let build_pass = ShadowBuildPass::new(ctx, set_layouts)?;
        let screen_pass = ScreenShadowPass::new(ctx, set_layouts, ray_tracing_available)?;
        Ok(ShadowGpu {
            pipeline,
            build_pass,
            screen_pass,
            targets: self.targets,
            cache: ShadowCacheState::default(),
            frame_index: 0,
            last_splits: [0.0; SHADOW_CASCADES],
            last_texel_world: [0.0; SHADOW_CASCADES],
            last_rt_active: false,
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
    last_splits: [f32; SHADOW_CASCADES],
    last_texel_world: [f32; SHADOW_CASCADES],
    last_rt_active: bool,
}

impl ShadowGpu {
    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下按脏着色器集合重建阴影管线；
    /// 深度写入着色器重载时自动清空级联缓存，保证下一帧立即按新着色器重绘。
    pub fn reload_pipelines_idle(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
        dirty: &HashSet<String>,
    ) -> Result<Vec<&'static str>> {
        let mut rebuilt = Vec::new();
        let depth_rebuilt = self.pipeline.reload_if_affected(
            ctx,
            layouts,
            self.targets.depth_format(),
            overrides,
            dirty,
            &mut rebuilt,
        )?;
        self.build_pass
            .reload_if_affected(ctx, layouts, overrides, dirty, &mut rebuilt)?;
        self.screen_pass
            .reload_if_affected(ctx, layouts, overrides, dirty, &mut rebuilt)?;
        if depth_rebuilt {
            self.cache.invalidate();
        }
        Ok(rebuilt)
    }

    /// 指定帧槽的阴影描述符集。
    #[must_use]
    pub fn frame_set(&self, slot: usize) -> DescSet {
        self.targets.frame_set(slot)
    }

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下重建屏幕阴影遮罩目标族（幂等）。
    pub fn resize_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.targets.ensure_screen_extent_idle(ctx, extent)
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
        let decision = self.cache.schedule(input);
        self.last_splits = decision.splits;
        self.last_texel_world = std::array::from_fn(|c| decision.effective[c].texel_world);
        decision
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

    /// 当前设备是否已建成可选 RT 太阳阴影管线。
    #[must_use]
    pub fn rt_supported(&self) -> bool {
        self.screen_pass.rt_eval_rec().is_some()
    }

    /// 最近一帧是否实际运行了 RT 太阳阴影后端。
    #[must_use]
    pub fn rt_active(&self) -> bool {
        self.last_rt_active
    }

    pub(crate) fn set_rt_active(&mut self, active: bool) {
        self.last_rt_active = active;
    }

    /// egui 面板与 BRP 共用的轻量化运行期快照。
    #[must_use]
    pub fn ui_snapshot(&self) -> ShadowUiSnapshot {
        ShadowUiSnapshot {
            map_size: self.targets.map_size(),
            depth_format: self.targets.depth_format_label(),
            depth_vram_bytes: self.targets.depth_vram_bytes(),
            rt_supported: self.rt_supported(),
            rt_active: self.last_rt_active,
            cache: self.cache.stats(),
            splits: self.last_splits,
            texel_world: self.last_texel_world,
        }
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
