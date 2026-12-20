//! 环境光照特性功能管家（[`IblFeature`]）：按 `FeatureTier::Feature` 接入统一独立渲染通道范式，
//! 收口 `IblSettings` + `SkySettings` 同步、脏帧烘焙规划、向 `FrameBlackboard` 稳定发布
//! `ibl_set` / `ibl_baked_this_frame` / `ibl_frame_summary`、`PreCompute` 通道投递、提交后
//! 捕获账本落账与热重载；核心常驻不可整包关闭或卸载。

use std::any::Any;

use bevy::prelude::World;

use ash_render_core::error::Result;
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::core::pipeline::render_pack_lifecycle::RenderPackLifecycle;
use ash_render_core::feature_pass::{
    FeaturePrepareCtx, FeaturePrepareOutcome, FeatureTier, RenderFeature, RenderPass,
    RenderPassQueue,
};
use crate::sky::SkySettings;
use ash_render_core::stats::frame_trace::{FrameTrace, SegmentId};
use ash_render_core::stats::prepared::SegmentOutcome;

use super::config::{IblBakeInput, IblBakePlan, IblSettings};
use super::ibl_gpu::{IblGpu, IblStage};
use super::passes::IblBakePass;

/// 托管器中环境光照功能包的稳定标识。
pub const IBL_FEATURE_ID: &str = "ibl";

/// 环境光照特性 `RenderFeature`（持有 [`IblGpu`] 与 [`IblBakePass`]，退出严格先管线后目标析构）。
pub struct IblFeature {
    gpu: IblGpu,
    settings: IblSettings,
    sky: SkySettings,
    pass: IblBakePass,
    pending_plan: IblBakePlan,
    last_outcome: SegmentOutcome,
}

impl IblFeature {
    /// 从阶段 A 产物完成阶段 B 管线装配并包装为独立特性 `RenderFeature`。
    ///
    /// # Errors
    /// 任一 IBL compute 管线创建失败。
    pub fn from_stage(stage: IblStage, ctx: &Context, shaders: &ShaderLibrary) -> Result<Self> {
        let gpu = stage.finish(ctx, shaders)?;
        Ok(Self {
            gpu,
            settings: IblSettings::default(),
            sky: SkySettings::default(),
            pass: IblBakePass::default(),
            pending_plan: IblBakePlan::default(),
            last_outcome: SegmentOutcome::NotReady("尚未备料"),
        })
    }

    /// 供控制面（`port/stats.rs`、`port/census.rs`）只读访问底层进程级目标与账本。
    #[must_use]
    pub(crate) fn gpu(&self) -> &IblGpu {
        &self.gpu
    }
}

impl RenderFeature for IblFeature {
    fn id(&self) -> &'static str {
        IBL_FEATURE_ID
    }

    fn label(&self) -> &'static str {
        "环境光照（IBL）"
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
        if let Some(&s) = world.get_resource::<IblSettings>() {
            self.settings = s;
        }
        if let Some(&sky) = world.get_resource::<SkySettings>() {
            self.sky = sky;
        }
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
        self.pending_plan = IblBakePlan::default();

        let bb = &ctx.blackboard;
        let ibl_active = self.settings.enabled && self.sky.enabled;
        let altitude = if bb.camera.valid {
            bb.camera.position.y
        } else {
            0.0
        };
        let plan = self.gpu.prepare(&IblBakeInput {
            sky: &self.sky,
            dir_to_light: bb.sun.dir_to_light,
            light_color: bb.sun.light_color,
            altitude,
            enabled: ibl_active,
        });

        let baked_this_frame = !plan.is_empty();
        // 无论是否触发脏帧重烘或是否开档，必稳定发布 IBL 恒绑集与主帧 UBO 摘要
        ctx.blackboard.feature.ibl_set = Some(self.gpu.frame_set());
        ctx.blackboard.feature.ibl_baked_this_frame = baked_this_frame;
        ctx.blackboard.feature.ibl_bake_sun_only = plan.capture && plan.sun_only_change;
        ctx.blackboard.feature.ibl_bake_delta = if plan.capture {
            plan.sun_change_delta
        } else {
            0.0
        };
        ctx.blackboard.feature.ibl_frame_summary = Some((
            u32::from(ibl_active),
            self.settings.mode,
            self.settings.intensity,
        ));

        self.pending_plan = plan;
        if baked_this_frame {
            self.pass.set_draw(Some(self.gpu.bake_draw(ctx.slot(), plan)));
            queue.enqueue_single(&self.pass);
        }

        let outcome = self.settings.trace_outcome(self.sky.enabled, baked_this_frame);
        self.last_outcome = outcome;
        Ok(FeaturePrepareOutcome::from_segment_outcome(outcome))
    }

    fn render_pass(&self, pass_index: usize) -> Option<&dyn RenderPass> {
        (pass_index == 0).then_some(&self.pass)
    }

    fn on_submitted(&mut self, _slot: usize) {
        let plan = std::mem::take(&mut self.pending_plan);
        self.gpu.on_submitted(plan);
    }

    fn write_segment_trace(&self, trace: &mut FrameTrace) {
        trace.apply(SegmentId::Ibl, self.last_outcome);
    }
}
