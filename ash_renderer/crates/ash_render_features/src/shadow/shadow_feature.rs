//! 级联方向光阴影特性功能管家（[`ShadowFeature`]）：按 `FeatureTier::Feature` 接入统一
//! 独立渲染通道范式，单模块编排三枚跨阶段通道：
//! - `pass_index = 0`：[`ShadowCommandPass`]（`AfterVisibility`，间接命令组装）；
//! - `pass_index = 1`：[`ShadowDepthPass`]（`ShadowDepth`，CSM 深度光栅化与首次布局初始化）；
//! - `pass_index = 2`：[`ShadowScreenRenderPass`]（`PreLighting`，全屏屏幕阴影遮罩与双边去噪）。
//!
//! 无论算法开/关或空场，每帧必向 `FrameBlackboard` 稳定发布 `shadow_set` 与 `shadow_mask_set`
//!（关档自动交出恒亮 1×1 白图兜底集），所有跨帧缓存/层号/初始化状态均延后至 `on_submitted` 落账。

use std::any::Any;

use bevy::math::ops::tan;
use bevy::math::Vec3;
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
use ash_render_core::resident::render_mode::RenderMode;
use ash_render_core::stats::frame_trace::{FrameTrace, SegmentId};
use ash_render_core::stats::prepared::SegmentOutcome;

use super::config::{
    cascade_matrices, ShadowBackend, ShadowCascadeInput, ShadowCascades, ShadowDebugMode,
    ShadowSettings, SHADOW_CASCADES,
};
use super::passes::{
    ScreenShadowDraw, ScreenShadowRtBindings, ShadowBuildParams, ShadowCacheCommit,
    ShadowCommandPass, ShadowDepthDraw, ShadowDepthPass, ShadowScheduleInput,
    ShadowScreenRenderPass, ShadowWriteDraw,
};
use super::resources::{
    pack_shadow_uniforms, ShadowUniformsData, MAX_MASK_CASCADES, SHADOW_FLAG_PCSS,
    SHADOW_FLAG_RT_BACKEND, SHADOW_FLAG_SMOOTH_BLEND, SHADOW_FLAG_TRANSPARENT,
};
use super::shadow_gpu::{ShadowGpu, ShadowStage, ShadowUiSnapshot};

/// 托管器中级联阴影功能包的稳定标识。
pub const SHADOW_FEATURE_ID: &str = "shadow";

/// 仅在 `queue_submit` 成功后提交给 [`ShadowGpu`] 的跨帧状态票据。
#[derive(Clone, Copy)]
struct PendingShadowSubmitted {
    cache_commit: ShadowCacheCommit,
    splits: [f32; SHADOW_CASCADES],
    texel_world: [f32; SHADOW_CASCADES],
    init_mask: u8,
    c0_layer: u32,
    dirty_mask: u8,
    clear_built: bool,
    rt_active: bool,
}

/// 级联阴影特性 `RenderFeature`（持有 [`ShadowGpu`] 与三枚独立通道，退出严格先管线后目标析构）。
pub struct ShadowFeature {
    gpu: ShadowGpu,
    settings: ShadowSettings,
    command_pass: ShadowCommandPass,
    depth_pass: ShadowDepthPass,
    screen_pass: ShadowScreenRenderPass,
    pending_submitted: Option<PendingShadowSubmitted>,
    last_depth_outcome: SegmentOutcome,
    last_screen_outcome: SegmentOutcome,
}

impl ShadowFeature {
    /// 从阶段 A 产物完成阶段 B 管线装配并包装为三通道独立特性 `RenderFeature`。
    ///
    /// # Errors
    /// 任一阴影 compute/图形管线创建失败。
    pub fn from_stage(
        stage: ShadowStage,
        ctx: &Context,
        set_layouts: &SetLayouts,
        shaders: &ShaderLibrary,
        ray_tracing_available: bool,
    ) -> Result<Self> {
        let gpu = stage.finish(ctx, set_layouts, shaders, ray_tracing_available)?;
        Ok(Self {
            gpu,
            settings: ShadowSettings::default(),
            command_pass: ShadowCommandPass::default(),
            depth_pass: ShadowDepthPass::default(),
            screen_pass: ShadowScreenRenderPass::default(),
            pending_submitted: None,
            last_depth_outcome: SegmentOutcome::NotReady("尚未备料"),
            last_screen_outcome: SegmentOutcome::NotReady("尚未备料"),
        })
    }

    /// 供快照接口与 BRP `shadow_stats` 消费的轻量化运行期只读快照。
    #[must_use]
    pub fn ui_snapshot(&self) -> ShadowUiSnapshot {
        self.gpu.ui_snapshot()
    }

    pub(crate) fn gpu(&self) -> &ShadowGpu {
        &self.gpu
    }

    pub(crate) fn gpu_mut(&mut self) -> &mut ShadowGpu {
        &mut self.gpu
    }
}

impl RenderFeature for ShadowFeature {
    fn id(&self) -> &'static str {
        SHADOW_FEATURE_ID
    }

    fn label(&self) -> &'static str {
        "级联方向光阴影（CSM/RT）"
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
        if let Some(s) = world.get_resource::<ShadowSettings>() {
            self.settings = s.clone();
        }
    }

    fn on_frame_begin(&mut self) {
        self.pending_submitted = None;
    }

    fn on_scene_unloaded(&mut self) {
        self.pending_submitted = None;
        self.gpu.invalidate_cache();
    }

    fn wants_rt_mask_alpha_test(&self) -> bool {
        self.settings.enabled && self.settings.backend == ShadowBackend::RayTraced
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
        self.command_pass.set_draw(None);
        self.depth_pass.set_draw(None);
        self.screen_pass.set_draw(None);
        self.pending_submitted = None;

        // 阴影调试视图激活时覆写显示模式为 Unlit，通知后续 SSR 与后处理跳过曝光/反射干扰灰度观察。
        if self.settings.debug_mode != ShadowDebugMode::Off {
            ctx.blackboard.scene.display_mode = RenderMode::Unlit;
        }

        let dev_ctx = ctx.device_ctx()?;
        let extent = ctx.blackboard.timing.extent;
        let slot = ctx.blackboard.timing.slot;
        let count = ctx.blackboard.scene.indirect_count;
        let scene_clean = ctx.blackboard.scene.shadow_scene_clean;
        let scene_aabb = ctx.blackboard.scene.scene_aabb;
        let camera = ctx.blackboard.camera;
        let sun = ctx.blackboard.sun;

        let (Some(frame_set), Some(gbuffer_set), Some(bindless_set), Some(instance_set)) = (
            ctx.blackboard.core_sets.frame_uniform_set,
            ctx.blackboard.core_sets.gbuffer_sampled_set,
            ctx.blackboard.core_sets.bindless_set,
            ctx.blackboard.core_sets.instance_set,
        ) else {
            return Err(VulkanError::Init(
                "ShadowFeature 备料缺少前置描述符集（frame/gbuffer/bindless/instance）".to_owned(),
            ));
        };
        let ray_set = ctx.blackboard.core_sets.ray_scene_set;
        let mesh_vertex_buffer = ctx.blackboard.core_targets.mesh_vertex_buffer;
        let mesh_index_buffer = ctx.blackboard.core_targets.mesh_index_buffer;

        // 1. 先判定 RT 后端是否实际激活（驱动标志位、CSM 缓存调度与通道选择共享同一真值）。
        let want_rt = self.settings.enabled
            && count > 0
            && self.settings.backend == ShadowBackend::RayTraced;
        let rt_active = want_rt && self.gpu.rt_supported() && ray_set.is_some();

        // 2. 确保目标尺寸、计算稳定级联拟合、纯规划缓存调度并写入本槽 800B 阴影 UBO。
        let preset = self.settings.preset();
        self.gpu.ensure_targets(dev_ctx, extent, preset.map_size)?;
        let map_size = self.gpu.targets().map_size();
        let dir_to_light = Vec3::from_slice(&sun.dir_to_light[..3]);
        let fresh = if camera.valid {
            cascade_matrices(&ShadowCascadeInput {
                camera_pos: camera.position,
                camera_forward: camera.forward,
                near: camera.near,
                fov: camera.fov,
                aspect_ratio: camera.aspect_ratio,
                dir_to_light,
                scene_aabb,
                shadow_distance: self.settings.shadow_distance,
                cascade_margins: preset.cascade_margins,
                map_sizes: [map_size; 4],
                depth_clamp_enabled: dev_ctx.depth_clamp_supported(),
            })
        } else {
            ShadowCascades::identity()
        };

        let (cam_pos, cam_forward, fov, aspect, near) = if camera.valid {
            (
                camera.position,
                camera.forward,
                camera.fov,
                camera.aspect_ratio,
                camera.near,
            )
        } else {
            (Vec3::ZERO, Vec3::NEG_Z, 1.0, 16.0 / 9.0, 0.1)
        };
        // RT 接管期间视为 CSM 非活跃，防止切回 CSM 时误沿用陈旧缓存深度图。
        let (decision, cache_commit) = self.gpu.plan_schedule(&ShadowScheduleInput {
            enabled: self.settings.enabled && !rt_active,
            force_update: self.settings.force_update,
            scene_clean,
            count,
            cam_pos,
            cam_forward,
            dir_to_light,
            fov,
            aspect,
            settings_key: self.settings.depth_settings_key(),
            preset,
            fresh: &fresh,
        });

        let c0_layer = self
            .gpu
            .targets()
            .peek_c0_layer((decision.dirty_mask & 1) != 0);
        let mut flags = 0u32;
        if preset.pcss_enabled {
            flags |= SHADOW_FLAG_PCSS;
        }
        if preset.smooth_cascade_blend {
            flags |= SHADOW_FLAG_SMOOTH_BLEND;
        }
        if self.settings.transparent_receive {
            flags |= SHADOW_FLAG_TRANSPARENT;
        }
        if rt_active {
            flags |= SHADOW_FLAG_RT_BACKEND;
        }
        let tan_sun = tan(self.settings.sun_angular_radius_deg.to_radians());
        let contact_steps = if preset.contact_steps > 0 {
            preset.contact_steps
        } else {
            8
        };
        let eff = decision.effective;
        let texel_world = std::array::from_fn(|c| eff[c].texel_world);
        let uniform = ShadowUniformsData {
            cascade_view_proj: std::array::from_fn(|c| eff[c].view_proj),
            planes: std::array::from_fn(|i| eff[i / 6].cull_planes[i % 6]),
            splits: decision.splits,
            camera_forward: if camera.valid {
                camera.forward.extend(0.0).to_array()
            } else {
                [0.0; 4]
            },
            camera_pos: if camera.valid {
                camera.position.extend(0.0).to_array()
            } else {
                [0.0; 4]
            },
            map_size: map_size as f32,
            enabled: f32::from(self.settings.enabled),
            c0_layer: c0_layer as f32,
            shadow_distance: decision.splits[3],
            texel_world,
            inv_span: std::array::from_fn(|c| eff[c].inv_span),
            pcss_params: [
                tan_sun,
                preset.blocker_taps as f32,
                preset.pcf_taps as f32,
                flags as f32,
            ],
            contact_params: [
                f32::from(self.settings.contact_shadows),
                contact_steps as f32,
                self.settings.contact_length,
                self.settings.contact_thickness,
            ],
            debug_params: [
                self.settings.debug_mode as u32 as f32,
                self.settings.debug_slice.min(3) as f32,
                (self.gpu.frame_index().wrapping_add(1) & 0xFFFF) as f32,
                0.0,
            ],
            screen_params: [extent.width as f32, extent.height as f32, near, 0.0],
        };
        self.gpu
            .targets_mut()
            .ubo(slot)
            .write(0, &pack_shadow_uniforms(&uniform))?;

        // 3. 组装三枚通道的录制束（首次初始化掩码与缓存状态均待提交后落账）。
        let (targets, pipeline, build_pass, screen_pass) = self.gpu.prepare_parts_mut();
        let init_mask = targets.peek_uninitialized_mask();
        let shadow_set = targets.frame_set(slot);

        let (build_draw, write_draw, depth_outcome) = if !self.settings.enabled {
            (
                None,
                None,
                SegmentOutcome::Disabled("ShadowSettings.enabled=false"),
            )
        } else if count == 0 {
            (None, None, SegmentOutcome::AutoSkipped("空场"))
        } else if rt_active {
            (None, None, SegmentOutcome::AutoSkipped("RT 太阳阴影后端接管"))
        } else if decision.dirty_mask == 0 {
            let reason = if decision.static_skipped {
                "静态缓存跳过"
            } else {
                "无脏级联"
            };
            (None, None, SegmentOutcome::AutoSkipped(reason))
        } else {
            let mask_cascades = self.settings.mask_cascades.clamp(1, MAX_MASK_CASCADES as u32);
            let backface_culling = self.settings.backface_culling;
            let vertex_buffer = mesh_vertex_buffer.ok_or_else(|| {
                VulkanError::Init("shadow 输入在场行非空但顶点池缺席——状态矛盾".to_owned())
            })?;
            let index_buffer = mesh_index_buffer.ok_or_else(|| {
                VulkanError::Init("shadow 输入在场行非空但索引池缺席——状态矛盾".to_owned())
            })?;
            let build = build_pass.draw(ShadowBuildParams {
                count,
                compact: targets.compact(),
                dirty_mask: decision.dirty_mask,
                mask_cascades,
                min_caster_texels: self.settings.min_caster_texels,
                backface_culling,
                counts: targets.counts(slot),
                counts_readback: targets.counts_readback(slot),
            });
            let write = ShadowWriteDraw {
                pipeline: pipeline.rec_for(backface_culling),
                double_sided_pipeline: backface_culling.then(|| pipeline.cull_none_rec()),
                mask_pipeline: pipeline.mask_rec(),
                instance_set,
                bindless_set,
                views: targets.cascade_views(c0_layer),
                map_size: targets.map_size(),
                commands: std::array::from_fn(|c| targets.command(slot, c)),
                double_sided_commands: std::array::from_fn(|c| {
                    targets.double_sided_command(slot, c)
                }),
                mask_commands: std::array::from_fn::<_, MAX_MASK_CASCADES, _>(|c| {
                    targets.mask_command(slot, c)
                }),
                command_count: count,
                counts: targets.counts(slot),
                compact: targets.compact(),
                dirty_mask: decision.dirty_mask,
                mask_cascades,
                vertex_buffer,
                index_buffer,
            };
            (Some(build), Some(write), SegmentOutcome::Recorded)
        };

        let mask_targets = targets.mask_targets();
        let screen_outcome = SegmentOutcome::gate(
            self.settings.enabled,
            "ShadowSettings.enabled=false",
            count > 0,
            "空场",
        );
        let (screen_draw, composite_mask_set) = if screen_outcome != SegmentOutcome::Recorded {
            (None, mask_targets.dummy_set())
        } else {
            // RT 软阴影共享两遍分离式双边去噪；0° 硬阴影免去噪以保留逐像素锐利硬边。
            let denoise = self.settings.denoise
                && !(rt_active && self.settings.sun_angular_radius_deg <= 0.05);
            let rt = if rt_active {
                screen_pass
                    .rt_eval_rec()
                    .zip(ray_set)
                    .map(|(rt_pipeline, rset)| ScreenShadowRtBindings {
                        pipeline: rt_pipeline,
                        instance_set,
                        bindless_set,
                        ray_set: rset,
                    })
            } else {
                None
            };
            let draw = ScreenShadowDraw {
                eval_pipeline: screen_pass.eval_rec(),
                rt,
                denoise_h_pipeline: screen_pass.denoise_h_rec(),
                denoise_v_pipeline: screen_pass.denoise_v_rec(),
                frame_set,
                gbuffer_set,
                shadow_set,
                extent,
                raw_image: mask_targets.raw_image(slot),
                raw_view: mask_targets.raw_view(slot),
                raw_set: mask_targets.raw_set(slot),
                final_image: mask_targets.final_image(slot),
                final_view: mask_targets.final_view(slot),
                final_set: mask_targets.final_set(slot),
                denoise,
            };
            // 两遍去噪（raw → final → raw）末段回写 raw，无论开/关去噪合成端恒绑 raw_set。
            (Some(draw), mask_targets.raw_set(slot))
        };

        // 4. 稳定向帧资源板发布阴影集与屏幕遮罩集，并按实际工作投递三枚通道。
        ctx.blackboard.feature.shadow_set = Some(shadow_set);
        ctx.blackboard.feature.shadow_mask_set = Some(composite_mask_set);

        let recorded_dirty = if build_draw.is_some() {
            decision.dirty_mask
        } else {
            0
        };
        if let Some(build) = build_draw {
            self.command_pass
                .set_draw(Some((build, instance_set, shadow_set)));
            queue.enqueue(0, &self.command_pass);
        }
        if write_draw.is_some() || init_mask != 0 {
            self.depth_pass.set_draw(Some(ShadowDepthDraw {
                write: write_draw,
                shadow_set,
                depth_array_image: targets.depth_array_image(),
                c0_layer,
                init_mask,
            }));
            queue.enqueue(1, &self.depth_pass);
        }
        if let Some(screen) = screen_draw {
            self.screen_pass.set_draw(Some(screen));
            queue.enqueue(2, &self.screen_pass);
        }

        let clear_built = cache_commit.clears_cache() || count == 0;
        self.pending_submitted = Some(PendingShadowSubmitted {
            cache_commit,
            splits: decision.splits,
            texel_world,
            init_mask,
            c0_layer,
            dirty_mask: recorded_dirty,
            clear_built,
            rt_active,
        });
        self.last_depth_outcome = depth_outcome;
        self.last_screen_outcome = screen_outcome;
        let summary = if depth_outcome == SegmentOutcome::Recorded
            || screen_outcome == SegmentOutcome::Recorded
        {
            SegmentOutcome::Recorded
        } else {
            depth_outcome
        };
        Ok(FeaturePrepareOutcome::from_segment_outcome(summary))
    }

    fn render_pass(&self, pass_index: usize) -> Option<&dyn RenderPass> {
        match pass_index {
            0 => Some(&self.command_pass),
            1 => Some(&self.depth_pass),
            2 => Some(&self.screen_pass),
            _ => None,
        }
    }

    fn on_submitted(&mut self, slot: usize) {
        if let Some(p) = self.pending_submitted.take() {
            self.gpu.commit_submitted(
                slot,
                p.cache_commit,
                p.splits,
                p.texel_world,
                p.init_mask,
                p.c0_layer,
                p.dirty_mask,
                p.clear_built,
                p.rt_active,
            );
        }
    }

    fn write_segment_trace(&self, trace: &mut FrameTrace) {
        trace.apply(SegmentId::ShadowCommands, self.last_depth_outcome);
        trace.apply(SegmentId::ShadowDepth, self.last_depth_outcome);
        trace.apply(SegmentId::ScreenShadow, self.last_screen_outcome);
    }
}
