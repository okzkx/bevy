//! 屏幕空间反射特性功能管家（[`ReflectionFeature`]）：按 `FeatureTier::Feature` 接入统一
//! 独立渲染通道范式，收口设置同步、帧备料、`AfterComposite` 通道投递、提交后时域历史翻转、
//! 窗口缩放与着色器热重载；核心常驻不可整包关闭或卸载（算法关档仍由 [`ReflectionSettings`] 控制）。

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

use super::config::ReflectionSettings;
use super::passes::{ReflectionPass, ReflectionPrepareInput, ReflectionSubmitted};
use super::reflection_gpu::{ReflectionGpu, ReflectionStage};
use super::resources::ReflectionTargets;

/// 托管器中屏幕空间反射功能包的稳定标识。
pub const REFLECTION_FEATURE_ID: &str = "reflection";

/// 屏幕空间反射特性 `RenderFeature`（持有 [`ReflectionGpu`] 与 [`ReflectionPass`]，退出自动先管线后目标析构）。
pub struct ReflectionFeature {
    gpu: ReflectionGpu,
    settings: ReflectionSettings,
    pass: ReflectionPass,
    pending_submitted: Option<ReflectionSubmitted>,
    last_outcome: SegmentOutcome,
}

impl ReflectionFeature {
    /// 从阶段 A 产物完成阶段 B 管线装配并包装为独立特性 `RenderFeature`。
    ///
    /// # Errors
    /// 任一反射管线创建失败。
    pub fn from_stage(
        stage: ReflectionStage,
        ctx: &Context,
        set_layouts: &SetLayouts,
        shaders: &ShaderLibrary,
    ) -> Result<Self> {
        let gpu = stage.finish(ctx, set_layouts, shaders)?;
        Ok(Self {
            gpu,
            settings: ReflectionSettings::default(),
            pass: ReflectionPass::default(),
            pending_submitted: None,
            last_outcome: SegmentOutcome::NotReady("尚未备料"),
        })
    }

    /// 供控制面（`port/stats.rs`）只读访问反射目标与写槽账本。
    #[must_use]
    pub(crate) fn targets(&self) -> &ReflectionTargets {
        self.gpu.targets()
    }
}

impl RenderFeature for ReflectionFeature {
    fn id(&self) -> &'static str {
        REFLECTION_FEATURE_ID
    }

    fn label(&self) -> &'static str {
        "屏幕空间反射（SSR）"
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
        if let Some(&s) = world.get_resource::<ReflectionSettings>() {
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
        self.pending_submitted = None;

        let bb = &ctx.blackboard;
        let (Some(frame_set), Some(gbuffer_set), Some(ibl_set), Some(scgi_set), Some(ssao_set)) = (
            bb.core_sets.frame_uniform_set,
            bb.core_sets.gbuffer_sampled_set,
            bb.feature.ibl_set,
            bb.feature.scgi_set,
            bb.feature.ssao_set,
        ) else {
            return Err(VulkanError::Init(
                "ReflectionFeature 备料缺少前置描述符集（frame/gbuffer/ibl/scgi/ssao）".to_owned(),
            ));
        };

        let camera = bb
            .camera
            .valid
            .then_some((bb.camera.position, bb.camera.rotation));
        let prep = self.gpu.prepare(
            ctx.device_ctx()?,
            ReflectionPrepareInput {
                settings: &self.settings,
                view_proj: bb.camera.view_proj,
                camera,
                mode: bb.scene.display_mode,
                slot: bb.timing.slot,
                extent: bb.timing.extent,
                hdr_image: bb.core_targets.hdr_image,
                hdr_view: bb.core_targets.hdr_view,
                frame_set,
                gbuffer_set,
                ibl_set,
                scgi_set,
                ssao_set,
            },
        )?;
        self.pending_submitted = prep.submitted;
        self.pass.set_draw(prep.prepared.draw);
        if self.pass.has_draw() {
            queue.enqueue_single(&self.pass);
        }
        self.last_outcome = prep.prepared.outcome;
        Ok(FeaturePrepareOutcome::from_segment_outcome(
            prep.prepared.outcome,
        ))
    }

    fn render_pass(&self, pass_index: usize) -> Option<&dyn RenderPass> {
        (pass_index == 0).then_some(&self.pass)
    }

    fn on_submitted(&mut self, slot: usize) {
        let submitted = self.pending_submitted.take();
        self.gpu.on_submitted(slot, submitted);
    }

    fn on_scene_unloaded(&mut self) {
        self.pending_submitted = None;
        self.pass.set_draw(None);
        self.gpu.reset_history();
    }

    fn write_segment_trace(&self, trace: &mut FrameTrace) {
        trace.apply(SegmentId::Ssr, self.last_outcome);
    }
}
