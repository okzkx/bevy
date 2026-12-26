//! 级联阴影运行时自治包：收拢 `ShadowPipeline` + `ShadowBuildPass` + `ScreenShadowPass` + `ShadowTargets`，
//! 统一两阶段初始化、拆除顺序、提交后缓存落账与只读诊断快照。

use ash::vk;

use ash_render_core::core::binding::set_layout::{SetLayout, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::error::Result;

use super::config::SHADOW_CASCADES;
use super::passes::{
    ScreenShadowPass, ShadowBuildPass, ShadowCacheCommit, ShadowCacheState, ShadowCacheStats,
    ShadowPipeline, ShadowScheduleDecision, ShadowScheduleInput,
};
use super::resources::ShadowTargets;

/// 供外置编辑器与 BRP `shadow_stats` 消费的只读运行时诊断快照（零 GPU 句柄）。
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
        shaders: &ShaderLibrary,
        ray_tracing_available: bool,
    ) -> Result<ShadowGpu> {
        let depth_format = self.targets.depth_format();
        let pipeline = ShadowPipeline::new(ctx, set_layouts, shaders, depth_format)?;
        let build_pass = ShadowBuildPass::new(ctx, set_layouts, shaders)?;
        let screen_pass = ScreenShadowPass::new(ctx, set_layouts, shaders, ray_tracing_available)?;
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
    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下重建屏幕阴影遮罩目标族（幂等）。
    pub(super) fn resize_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.targets.ensure_screen_extent_idle(ctx, extent)
    }

    /// 按脏着色器集合热重载受影响的阴影管线；深度写或命令组装重建时同步清空级联缓存。
    pub(super) fn reload_pipelines_idle(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        let depth_rebuilt = self
            .pipeline
            .reload_if_affected(r, self.targets.depth_format())?;
        let before_build = r.rebuilt_len();
        self.build_pass.reload_if_affected(r)?;
        let build_rebuilt = r.rebuilt_len() > before_build;
        self.screen_pass.reload_if_affected(r)?;
        if depth_rebuilt || build_rebuilt {
            self.invalidate_cache();
        }
        Ok(())
    }

    /// 确保深度数组分辨率与屏幕遮罩尺寸对齐当前质量档位与窗口尺寸；深度数组重建时自动清空级联缓存。
    pub(super) fn ensure_targets(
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

    /// 纯规划本帧级联缓存调度，不提前修改状态机（提交成功后由 [`Self::commit_submitted`] 落账）。
    #[must_use]
    pub(super) fn plan_schedule(
        &self,
        input: &ShadowScheduleInput<'_>,
    ) -> (ShadowScheduleDecision, ShadowCacheCommit) {
        self.cache.plan(input)
    }

    /// 仅在 `queue_submit` 成功后推进帧号、缓存状态机、深度数组布局/c0 层与各帧槽已建级联掩码。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn commit_submitted(
        &mut self,
        slot: usize,
        cache_commit: ShadowCacheCommit,
        splits: [f32; SHADOW_CASCADES],
        texel_world: [f32; SHADOW_CASCADES],
        init_mask: u8,
        c0_layer: u32,
        dirty_mask: u8,
        clear_built: bool,
        rt_active: bool,
    ) {
        self.frame_index = self.frame_index.wrapping_add(1);
        self.cache.commit(cache_commit);
        self.targets
            .commit_submitted(slot, init_mask, c0_layer, dirty_mask, clear_built);
        self.last_splits = splits;
        self.last_texel_world = texel_world;
        self.last_rt_active = rt_active;
    }

    #[must_use]
    pub(super) fn frame_index(&self) -> u32 {
        self.frame_index
    }

    /// 主动清空级联缓存与各帧槽已建级联标记。
    pub(crate) fn invalidate_cache(&mut self) {
        self.cache.invalidate();
        self.targets.clear_built_cascades();
    }

    /// 当前设备是否已建成可选 RT 太阳阴影管线。
    #[must_use]
    pub(super) fn rt_supported(&self) -> bool {
        self.screen_pass.rt_eval_rec().is_some()
    }

    /// 供快照接口与 `shadow_stats` 共用的轻量化运行期快照。
    #[must_use]
    pub(super) fn ui_snapshot(&self) -> ShadowUiSnapshot {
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
    pub(super) fn prepare_parts_mut(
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
