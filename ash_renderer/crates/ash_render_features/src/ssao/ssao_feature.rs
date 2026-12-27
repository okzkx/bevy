//! 屏幕空间环境光遮蔽特性功能管家（[`SsaoFeature`]）：按 `FeatureTier::Feature` 接入统一
//! 独立渲染通道范式，收口设置同步、帧备料、向 `FrameBlackboard` 稳定发布 `ssao_set`
//!（算法关档时自动交出 1×1 白图兜底集保证延迟合成管线布局恒定）、`PreLighting` 通道投递、
//! 提交后新鲜度发布、缩窗与热重载；核心常驻不可整包关闭或卸载。

use std::any::Any;

use bevy::prelude::World;

use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::binding::set_layout::SetLayouts;
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::feature_pass::{
    FeaturePrepareCtx, FeaturePrepareOutcome, FeatureResizeCtx, FeatureTier, RenderFeature,
    RenderPass, RenderPassQueue,
};
use ash_render_core::stats::frame_trace::{FrameTrace, SegmentId};
use ash_render_core::stats::prepared::SegmentOutcome;

use super::config::SsaoSettings;
use super::passes::{SsaoPass, SsaoPrepareInput};
use super::resources::SsaoTargets;
use super::ssao_gpu::{SsaoGpu, SsaoStage};

/// 托管器中环境光遮蔽功能包的稳定标识。
pub const SSAO_FEATURE_ID: &str = "ssao";

/// 环境光遮蔽特性 `RenderFeature`（持有 [`SsaoGpu`] 与 [`SsaoPass`]，退出先管线后目标析构）。
pub struct SsaoFeature {
    gpu: SsaoGpu,
    settings: SsaoSettings,
    pass: SsaoPass,
    recorded_this_frame: bool,
    last_outcome: SegmentOutcome,
}

impl SsaoFeature {
    /// 从阶段 A 产物完成阶段 B 管线装配并包装为独立特性 `RenderFeature`。
    ///
    /// # Errors
    /// 任一 SSAO compute 管线创建失败。
    pub fn from_stage(
        stage: SsaoStage,
        ctx: &Context,
        set_layouts: &SetLayouts,
        shaders: &ShaderLibrary,
    ) -> Result<Self> {
        let gpu = stage.finish(ctx, set_layouts, shaders)?;
        Ok(Self {
            gpu,
            settings: SsaoSettings::default(),
            pass: SsaoPass::default(),
            recorded_this_frame: false,
            last_outcome: SegmentOutcome::NotReady("尚未备料"),
        })
    }

    /// 供控制面（`port/stats.rs`）只读访问 AO 目标与写槽账本。
    #[must_use]
    pub(crate) fn targets(&self) -> &SsaoTargets {
        self.gpu.targets()
    }
}

impl RenderFeature for SsaoFeature {
    fn id(&self) -> &'static str {
        SSAO_FEATURE_ID
    }

    fn label(&self) -> &'static str {
        "环境光遮蔽（SSAO）"
    }

    fn tier(&self) -> FeatureTier {
        FeatureTier::Feature
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn extract_settings(&mut self, world: &mut World) {
        if let Some(&s) = world.get_resource::<SsaoSettings>() {
            self.settings = s;
        }
    }

    fn resize_idle(&mut self, rc: &FeatureResizeCtx<'_>) -> Result<()> {
        self.gpu.resize_idle(rc.device_ctx()?, rc.extent)
    }

    fn reload_pipelines_idle(&mut self, reloader: &mut PipelineReloader<'_>) -> Result<()> {
        self.gpu.reload_pipelines_idle(reloader)
    }

    fn prepare(
        &mut self,
        ctx: &mut FeaturePrepareCtx<'_>,
        queue: &mut RenderPassQueue,
    ) -> Result<FeaturePrepareOutcome> {
        self.pass.set_draw(None);
        self.recorded_this_frame = false;

        let (Some(frame_set), Some(gbuffer_set)) = (
            ctx.blackboard.core_sets.frame_uniform_set,
            ctx.blackboard.core_sets.gbuffer_sampled_set,
        ) else {
            return Err(VulkanError::Init(
                "SsaoFeature 备料缺少前置描述符集（frame/gbuffer）".to_owned(),
            ));
        };

        let (prep, ao_set) = self.gpu.prepare(
            ctx.device_ctx()?,
            SsaoPrepareInput {
                extent: ctx.blackboard.timing.extent,
                settings: &self.settings,
                slot: ctx.blackboard.timing.slot,
                frame_set,
                gbuffer_set,
            },
        )?;
        // 无论内部算法开关是否启用，必向帧资源板发布合法 AO 采样集（关档为 1×1 白图兜底集）
        ctx.blackboard.feature.ssao_set = Some(ao_set);
        ctx.blackboard.feature.ssao_direct_strength = if self.settings.enabled {
            self.settings.direct_ao_strength.clamp(0.0, 1.0)
        } else {
            0.0
        };

        self.pass.set_draw(prep.draw);
        if self.pass.has_draw() {
            self.recorded_this_frame = true;
            queue.enqueue_single(&self.pass);
        }
        self.last_outcome = prep.outcome;
        Ok(FeaturePrepareOutcome::from_segment_outcome(prep.outcome))
    }

    fn render_pass(&self, pass_index: usize) -> Option<&dyn RenderPass> {
        (pass_index == 0).then_some(&self.pass)
    }

    fn on_submitted(&mut self, slot: usize) {
        let recorded = self.recorded_this_frame;
        self.recorded_this_frame = false;
        self.gpu.on_submitted(slot, recorded);
    }

    fn on_scene_unloaded(&mut self) {
        self.recorded_this_frame = false;
        self.pass.set_draw(None);
        self.gpu.reset_written();
    }

    fn write_segment_trace(&self, trace: &mut FrameTrace) {
        trace.apply(SegmentId::Ssao, self.last_outcome);
    }
}
