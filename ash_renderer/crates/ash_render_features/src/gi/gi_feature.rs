//! 表面缓存全局光照特性功能管家（[`GiFeature`]）：按 `FeatureTier::Feature` 接入统一
//! 独立渲染通道范式，单模块编排两枚跨阶段通道：
//! - `pass_index = 0`：[`GiMainPass`]（`PreLighting`，世界体素缓存 + 辐射估计 + 滤波 + 屏幕消费链）；
//! - `pass_index = 1`：[`GiDebugViewPass`]（`AfterPostLdr`，面片/体素线框调试叠图）。
//!
//! 同时自治维护 `GiFrameState`、场景自适应 Volume 规格调整（帧尾回写 `GiSettings`）、
//! 帧首未提交资格失效、帧槽 fence 就绪 160B 异步统计收割、`FrameBlackboard` 产出发布
//!（`scgi_set`、`gi_frame_summary`、`outdoor_sky_openness`）与提交后新鲜度落账；核心常驻不可卸载。

use std::any::Any;

use ash::vk;
use bevy::prelude::World;

use ash_render_core::core::binding::set_layout::SetLayouts;
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::error::{Result, VulkanError};
use ash_render_core::feature_pass::{
    FeaturePrepareCtx, FeaturePrepareOutcome, FeatureResizeCtx, FeatureTier, RenderFeature,
    RenderPass, RenderPassQueue,
};
use ash_render_core::stats::frame_trace::{FrameTrace, SegmentId};
use ash_render_core::stats::prepared::SegmentOutcome;

use super::config::{GiSettings, SurfaceCacheConfig};
use super::gi_gpu::{GiGpu, GiStage};
use super::passes::{
    GiDebugViewPass, GiEmissiveIncrement, GiFrameState, GiMainPass, GiPrepareContext,
};

/// 托管器中表面缓存全局光照功能包的稳定标识。
pub const GI_FEATURE_ID: &str = "gi";

#[derive(Clone, Copy)]
struct PendingGiSubmitted {
    normal_source: u32,
    has_gi: bool,
    has_estimation: bool,
    has_scgi: bool,
    extent: vk::Extent2D,
}

/// 表面缓存 GI 特性 `RenderFeature`（持有 [`GiGpu`]、跨帧门控态与两枚独立通道）。
pub struct GiFeature {
    gpu: GiGpu,
    settings: GiSettings,
    state: GiFrameState,
    main_pass: GiMainPass,
    debug_view_pass: GiDebugViewPass,
    pending_submitted: Option<PendingGiSubmitted>,
    pending_adapted_config: Option<SurfaceCacheConfig>,
    pending_scene_reset: bool,
    last_outcome: SegmentOutcome,
}

impl GiFeature {
    /// 从阶段 A 产物完成阶段 B 管线装配并包装为两通道独立特性 `RenderFeature`。
    ///
    /// # Errors
    /// 任一 GI compute/图形管线创建失败。
    pub fn from_stage(
        stage: GiStage,
        ctx: &Context,
        set_layouts: &SetLayouts,
        shaders: &ShaderLibrary,
        ray_tracing_available: bool,
    ) -> Result<Self> {
        let gpu = stage.finish(ctx, set_layouts, shaders, ray_tracing_available)?;
        Ok(Self {
            gpu,
            settings: GiSettings::default(),
            state: GiFrameState::default(),
            main_pass: GiMainPass::default(),
            debug_view_pass: GiDebugViewPass::default(),
            pending_submitted: None,
            pending_adapted_config: None,
            pending_scene_reset: false,
            last_outcome: SegmentOutcome::NotReady("尚未备料"),
        })
    }

    /// 供控制面（`gi_port`）只读访问底层常驻表与双缓冲 SCGI 目标。
    #[must_use]
    pub(crate) fn gpu(&self) -> &GiGpu {
        &self.gpu
    }

    /// 供控制面（`gi_port`）可变访问底层常驻表。
    pub(crate) fn gpu_mut(&mut self) -> &mut GiGpu {
        &mut self.gpu
    }

    /// 控制面关态按新规格重建常驻表、清空 SCGI 历史并同步重置跨帧状态机。
    pub(crate) fn rebuild_table(
        &mut self,
        ctx: &Context,
        config: SurfaceCacheConfig,
    ) -> Result<()> {
        self.gpu.rebuild_table(ctx, config)?;
        self.state.on_table_rebuilt();
        Ok(())
    }

    /// 供昼夜校色读取的相机上半球纯几何天空开放度（GI 关闭或无样本时返回 `None`）。
    #[must_use]
    pub fn camera_sky_openness(&self) -> Option<f32> {
        self.settings
            .enabled
            .then(|| self.gpu.camera_sky_openness())
            .flatten()
    }
}

/// 打包写入主帧 UBO 的 SCGI 合成参数 `[enable, gi_intensity_bits, so_strength_bits, outdoor_factor_bits]`。
#[must_use]
pub(crate) fn compute_scgi_pack(
    settings: &GiSettings,
    scgi_this_frame: bool,
    outdoor_factor: f32,
) -> [u32; 4] {
    let so_strength = if settings.specular_occlusion {
        settings.specular_occlusion_strength.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let outdoor_gate = if outdoor_factor.is_finite() {
        outdoor_factor.clamp(0.0, 1.0)
    } else {
        1.0
    };
    [
        u32::from(scgi_this_frame),
        settings.gi_intensity.clamp(0.0, 4.0).to_bits(),
        so_strength.to_bits(),
        outdoor_gate.to_bits(),
    ]
}

impl RenderFeature for GiFeature {
    fn id(&self) -> &'static str {
        GI_FEATURE_ID
    }

    fn label(&self) -> &'static str {
        "表面缓存全局光照（SCGI）"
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
        if let Some(adapted) = self.pending_adapted_config.take()
            && let Some(mut s) = world.get_resource_mut::<GiSettings>()
            && s.auto_volume
        {
            s.config = adapted;
        }
        if let Some(&s) = world.get_resource::<GiSettings>() {
            self.settings = s;
        }
    }

    fn flush_world_updates(&mut self, world: &mut World) {
        if let Some(adapted) = self.pending_adapted_config.take()
            && let Some(mut s) = world.get_resource_mut::<GiSettings>()
            && s.auto_volume
        {
            s.config = adapted;
        }
    }

    fn on_frame_begin(&mut self) {
        self.gpu.invalidate_frame_submission();
    }

    fn on_scene_unloaded(&mut self) {
        self.pending_scene_reset = true;
        self.pending_submitted = None;
        self.pending_adapted_config = None;
        self.state.on_table_rebuilt();
        self.gpu.reset_scgi_history();
        self.gpu.reset_cached_stats();
    }

    fn on_slot_ready(&mut self, slot: usize) -> Result<()> {
        self.gpu.on_slot_ready(slot)
    }

    fn wants_rt_mask_alpha_test(&self) -> bool {
        self.settings.mask_alpha_test
    }

    fn resize_idle(&mut self, rc: &FeatureResizeCtx<'_>) -> Result<()> {
        self.gpu.resize_idle(rc.device_ctx()?, rc.extent)
    }

    fn reload_pipelines_idle(&mut self, reloader: &mut PipelineReloader<'_>) -> Result<()> {
        let before = reloader.rebuilt_len();
        self.gpu.reload_pipelines_idle(reloader)?;
        if reloader.rebuilt_len() > before {
            // GI 管线热重载后解除静态冻结、重跑自发光表并清空屏幕时域历史，使新着色器立即生效。
            self.state.on_table_rebuilt();
            self.gpu.reset_scgi_history();
        }
        Ok(())
    }

    fn prepare(
        &mut self,
        ctx: &mut FeaturePrepareCtx<'_>,
        queue: &mut RenderPassQueue,
    ) -> Result<FeaturePrepareOutcome> {
        self.main_pass.set_draw(None);
        self.debug_view_pass.set_draw(None);
        self.pending_submitted = None;

        let dev_ctx = ctx.device_ctx()?;
        let bb = &ctx.blackboard;
        let (
            Some(frame_set),
            Some(gbuffer_set),
            Some(ibl_set),
            Some(instance_set),
            Some(texture_set),
        ) = (
            bb.core_sets.frame_uniform_set,
            bb.core_sets.gbuffer_sampled_set,
            bb.feature.ibl_set,
            bb.core_sets.instance_set,
            bb.core_sets.bindless_set,
        )
        else {
            return Err(VulkanError::Init(
                "GiFeature 备料缺少前置描述符集（frame/gbuffer/ibl/instance/bindless）".to_owned(),
            ));
        };

        let slot = bb.timing.slot;
        let extent = bb.timing.extent;
        let scene_extents = bb.scene.scene_extents;
        let instance_count = bb.scene.indirect_count;
        let scene_clean = bb.scene.scene_clean;
        let geometry_clean = bb.scene.geometry_clean;
        let emissive_scene_clean = bb.scene.emissive_scene_clean;
        let streaming_active = bb.scene.streaming_active;
        let volume_aabb_ready = bb.scene.volume_aabb_ready;
        let outdoor_factor = bb.scene.outdoor_factor;

        // 场景卸载后的表重建与自适应 Volume 收敛在单次排空内，避免同帧双重建；保留当前画质档位 res。
        if self.pending_scene_reset {
            self.pending_scene_reset = false;
            let mut cfg = if self.settings.auto_volume {
                let default_cfg = SurfaceCacheConfig::default();
                SurfaceCacheConfig::from_size(
                    default_cfg.size(),
                    self.settings.config.res,
                    default_cfg.cascades,
                    self.settings.config.capacity,
                )
            } else {
                self.settings.config
            };
            if self.settings.auto_volume
                && instance_count > 0
                && volume_aabb_ready
                && scene_extents.is_finite()
                && scene_extents.length() > 1.0
            {
                cfg = super::config::volume::auto_config_for_bounds(cfg, scene_extents);
            }
            unsafe { dev_ctx.device.device_wait_idle()? };
            self.gpu.rebuild_table(dev_ctx, cfg)?;
            self.state.on_table_rebuilt();
            if self.settings.auto_volume {
                self.settings.config = cfg;
                self.pending_adapted_config = Some(cfg);
            }
        } else if self.gpu.maybe_adapt_volume(
            dev_ctx,
            &mut self.settings,
            scene_extents,
            instance_count,
            volume_aabb_ready,
        )? {
            self.state.on_table_rebuilt();
            if self.settings.auto_volume {
                self.pending_adapted_config = Some(self.settings.config);
            }
        }

        let mut prepared = self.gpu.prepare(GiPrepareContext {
            ctx: dev_ctx,
            slot,
            extent,
            settings: &self.settings,
            state: &mut self.state,
            camera_pos: bb.camera.valid.then_some(bb.camera.position),
            scene_aabb: bb.scene.scene_aabb,
            view_proj: bb.camera.view_proj,
            scene_clean,
            geometry_clean,
            emissive_scene_clean,
            streaming_active,
            outdoor_factor,
            env_bake: bb.feature.ibl_baked_this_frame,
            env_bake_sun_only: bb.feature.ibl_bake_sun_only,
            env_bake_delta: bb.feature.ibl_bake_delta,
            dir_to_light: bb.sun.dir_to_light,
            light_color: bb.sun.light_color,
            ambient_color: bb.sun.ambient_color,
            ibl_summary: bb.feature.ibl_frame_summary.unwrap_or((0, 0, 0.0)),
            sky_uniform: bb.sun.sky_uniform,
            frame_set,
            gbuffer_set,
            ibl_set,
            ldr: (
                bb.core_targets.ldr_view,
                bb.core_targets.ldr_image,
                bb.core_targets.ldr_extent,
            ),
            instance_set,
            texture_set,
            ray_set: bb.core_sets.ray_scene_set,
            instance_count,
            active_lights: bb.active_lights(),
            light_dirty_writes_total: bb.light_dirty_writes_total(),
            emissive_increment: GiEmissiveIncrement {
                slots: bb.dirty_model_slots(),
                model_only: bb.scene.model_only,
                lod_pending: bb.scene.lod_pending,
            },
            dirty_model_bounds: bb.dirty_model_bounds(),
        })?;

        let scgi_pack = compute_scgi_pack(&self.settings, prepared.scgi_consumer, outdoor_factor);
        let outcome = prepared.prepared.outcome;
        let has_gi = prepared.prepared.draw.is_some();
        let has_estimation = prepared
            .prepared
            .draw
            .as_ref()
            .is_some_and(|d| d.estimation.is_some());
        let has_scgi = prepared
            .prepared
            .draw
            .as_ref()
            .is_some_and(|d| d.upsample.is_some());

        // 拆离调试视图至独立 `AfterPostLdr` 通道，主通道留于 `PreLighting`
        let debug_view = prepared
            .prepared
            .draw
            .as_mut()
            .and_then(|d| d.view.take());
        if let Some(draw) = prepared.prepared.draw {
            self.main_pass.set_draw(Some(draw));
            queue.enqueue(0, &self.main_pass);
        }
        if let Some(view) = debug_view {
            self.debug_view_pass.set_draw(Some(view));
            queue.enqueue(1, &self.debug_view_pass);
        }

        ctx.blackboard.feature.scgi_set = Some(prepared.scgi_set);
        ctx.blackboard.feature.gi_set = Some(self.gpu.tables().set(slot));
        ctx.blackboard.feature.gi_frame_summary = Some(scgi_pack);
        ctx.blackboard.feature.outdoor_sky_openness = self.camera_sky_openness();

        self.pending_submitted = Some(PendingGiSubmitted {
            normal_source: self.settings.normal_source,
            has_gi,
            has_estimation,
            has_scgi,
            extent,
        });
        self.last_outcome = outcome;
        Ok(FeaturePrepareOutcome::from_segment_outcome(outcome))
    }

    fn render_pass(&self, pass_index: usize) -> Option<&dyn RenderPass> {
        match pass_index {
            0 => Some(&self.main_pass),
            1 => Some(&self.debug_view_pass),
            _ => None,
        }
    }

    fn on_submitted(&mut self, slot: usize) {
        if let Some(p) = self.pending_submitted.take() {
            self.gpu.on_submitted(
                slot,
                p.has_gi,
                p.normal_source,
                p.has_estimation,
                p.has_scgi,
                p.extent,
            );
        }
    }

    fn write_segment_trace(&self, trace: &mut FrameTrace) {
        trace.apply(SegmentId::Scgi, self.last_outcome);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scgi_pack_clamps_intensity_and_gates_specular_occlusion() {
        let settings = GiSettings {
            gi_intensity: 9.5,
            specular_occlusion: true,
            specular_occlusion_strength: 1.5,
            ..GiSettings::default()
        };
        let pack = compute_scgi_pack(&settings, true, 0.0);
        assert_eq!(pack[0], 1);
        assert_eq!(f32::from_bits(pack[1]), 4.0);
        assert_eq!(f32::from_bits(pack[2]), 1.0);
        assert_eq!(f32::from_bits(pack[3]), 0.0);

        let pack_outdoor = compute_scgi_pack(&settings, true, 1.5);
        assert_eq!(f32::from_bits(pack_outdoor[3]), 1.0);
        let pack_nan = compute_scgi_pack(&settings, true, f32::NAN);
        assert_eq!(f32::from_bits(pack_nan[3]), 1.0);

        let off = GiSettings {
            specular_occlusion: false,
            specular_occlusion_strength: 0.8,
            ..settings
        };
        let pack_off = compute_scgi_pack(&off, false, 0.5);
        assert_eq!(pack_off[0], 0);
        assert_eq!(f32::from_bits(pack_off[2]), 0.0);
        assert_eq!(f32::from_bits(pack_off[3]), 0.5);
    }
}
