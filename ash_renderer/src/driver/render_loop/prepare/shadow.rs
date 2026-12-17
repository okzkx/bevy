//! 级联阴影的帧侧单元：取用束（ShadowInput）、稳定级联拟合 + 缓存调度 + UBO 写入，
//! 以及 shadow 录制束组装（shadow_frame_draw，含 ScreenShadow 与可选双边去噪）。

use ash::vk;
use bevy::{ecs::system::SystemParam, math::ops::tan, prelude::*};

use crate::{
    common::error_syntax::{OptionTierExt, ResultTierExt},
    render::{
        shadow_prep::{
            cascade_matrices, pack_shadow_uniforms, ScreenShadowDraw, ScreenShadowRtBindings,
            ShadowBuildParams, ShadowCascadeInput, ShadowCascades, ShadowPasses,
            ShadowScheduleInput, ShadowUniformsData, ShadowWriteDraw, MAX_MASK_CASCADES,
            SHADOW_FLAG_PCSS, SHADOW_FLAG_RT_BACKEND, SHADOW_FLAG_SMOOTH_BLEND,
            SHADOW_FLAG_TRANSPARENT,
        },
        Context, DescSet, InstanceTable, MeshPool, SegmentOutcome, ShadowBackend, ShadowFrameDraw,
        ShadowGpu, ShadowSettings,
    },
};

use crate::driver::view::{FrameLight, FrameView};

/// 级联阴影：自治 GPU 包 + 运行期设置。
#[derive(SystemParam)]
pub(in crate::driver) struct ShadowInput<'w> {
    pub(in crate::driver) gpu: ResMut<'w, ShadowGpu>,
    pub(in crate::driver) settings: Res<'w, ShadowSettings>,
}

/// 帧备料期调度结果（传给 `shadow_frame_draw` 决定本帧录制哪些级联与 c0 层号）。
#[derive(Clone, Copy)]
pub(in crate::driver) struct ShadowPlan {
    pub(in crate::driver) dirty_mask: u8,
    pub(in crate::driver) static_skipped: bool,
    pub(in crate::driver) c0_layer: u32,
}

/// `ShadowInput::prepare_ubo` 输入束。
pub(in crate::driver) struct ShadowUboArgs<'a> {
    pub(in crate::driver) ctx: &'a Context,
    pub(in crate::driver) extent: vk::Extent2D,
    pub(in crate::driver) slot: usize,
    pub(in crate::driver) view: &'a FrameView,
    pub(in crate::driver) light: &'a FrameLight,
    pub(in crate::driver) scene_aabb: Option<(Vec3, Vec3)>,
    pub(in crate::driver) scene_clean: bool,
    pub(in crate::driver) count: u32,
}

impl ShadowInput<'_> {
    /// 对齐深度数组/遮罩尺寸、计算稳定级联拟合、推进缓存/错帧调度并写入本帧槽 800B shadow UBO。
    pub(in crate::driver) fn prepare_ubo(
        &mut self,
        args: ShadowUboArgs<'_>,
    ) -> Result<ShadowPlan, BevyError> {
        let ShadowUboArgs {
            ctx,
            extent,
            slot,
            view,
            light,
            scene_aabb,
            scene_clean,
            count,
        } = args;
        let preset = self.settings.preset();
        self.gpu
            .ensure_targets(ctx, extent, preset.map_size)
            .or_fatal("shadow 目标重建失败，渲染链无法继续")?;

        let map_size = self.gpu.targets().map_size();
        let dir_to_light = Vec3::from_slice(&light.dir_to_light[..3]);
        let fresh = match view.camera {
            Some(cam) => cascade_matrices(&ShadowCascadeInput {
                camera_pos: cam.pos,
                camera_forward: cam.forward(),
                near: cam.near,
                fov: cam.fov,
                aspect_ratio: cam.aspect_ratio,
                dir_to_light,
                scene_aabb,
                shadow_distance: self.settings.shadow_distance,
                cascade_margins: preset.cascade_margins,
                map_sizes: [map_size; 4],
                depth_clamp_enabled: ctx.depth_clamp_supported(),
            }),
            None => ShadowCascades::identity(),
        };

        let (cam_pos, cam_forward, fov, aspect, near) = match view.camera {
            Some(cam) => (cam.pos, cam.forward(), cam.fov, cam.aspect_ratio, cam.near),
            None => (Vec3::ZERO, Vec3::NEG_Z, 1.0, 16.0 / 9.0, 0.1),
        };
        let decision = self.gpu.schedule(&ShadowScheduleInput {
            enabled: self.settings.enabled,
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
            .targets_mut()
            .advance_c0_layer((decision.dirty_mask & 1) != 0);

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
        if self.settings.backend == ShadowBackend::RayTraced {
            flags |= SHADOW_FLAG_RT_BACKEND;
        }
        let tan_sun = tan(self.settings.sun_angular_radius_deg.to_radians());
        let contact_steps = if preset.contact_steps > 0 {
            preset.contact_steps
        } else {
            8
        };

        let eff = decision.effective;
        let uniform = ShadowUniformsData {
            cascade_view_proj: std::array::from_fn(|c| eff[c].view_proj),
            planes: std::array::from_fn(|i| eff[i / 6].cull_planes[i % 6]),
            splits: decision.splits,
            camera_forward: view
                .camera
                .map(|c| c.forward().extend(0.0).to_array())
                .unwrap_or([0.0; 4]),
            camera_pos: view.camera_pos4(),
            map_size: map_size as f32,
            enabled: f32::from(self.settings.enabled),
            c0_layer: c0_layer as f32,
            shadow_distance: decision.splits[3],
            texel_world: std::array::from_fn(|c| eff[c].texel_world),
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
                (self.gpu.frame_index() & 0xFFFF) as f32,
                0.0,
            ],
            screen_params: [extent.width as f32, extent.height as f32, near, 0.0],
        };
        self.gpu
            .targets_mut()
            .ubo(slot)
            .write(0, &pack_shadow_uniforms(&uniform))
            .or_fatal("shadow UBO 写失败，渲染链无法继续")?;

        Ok(ShadowPlan {
            dirty_mask: decision.dirty_mask,
            static_skipped: decision.static_skipped,
            c0_layer,
        })
    }
}

/// `shadow_frame_draw` 输入束。
pub(in crate::driver) struct ShadowDrawArgs<'a> {
    pub(in crate::driver) plan: ShadowPlan,
    pub(in crate::driver) instances: &'a InstanceTable,
    pub(in crate::driver) pool: &'a MeshPool,
    pub(in crate::driver) frame_set: DescSet,
    pub(in crate::driver) gbuffer_set: DescSet,
    pub(in crate::driver) bindless_set: DescSet,
    pub(in crate::driver) ray_set: Option<DescSet>,
    pub(in crate::driver) extent: vk::Extent2D,
    pub(in crate::driver) slot: usize,
    pub(in crate::driver) count: u32,
}

/// `shadow_frame_draw` 产出：录制束 + ③ 阴影深度追踪结论 + ⑤ 屏幕阴影遮罩追踪结论。
pub(in crate::driver) struct ShadowFramePrepared {
    pub(in crate::driver) draw: ShadowFrameDraw,
    pub(in crate::driver) depth_outcome: SegmentOutcome,
    pub(in crate::driver) screen_outcome: SegmentOutcome,
}

/// 一帧 shadow 录制束 + 自报追踪（命令组装 + 深度光栅化 + 独立 ScreenShadow 遮罩或可选 RT 后端）。
pub(in crate::driver) fn shadow_frame_draw(
    shadow: &mut ShadowInput,
    args: ShadowDrawArgs<'_>,
) -> Result<ShadowFramePrepared, BevyError> {
    let ShadowDrawArgs {
        plan,
        instances,
        pool,
        frame_set,
        gbuffer_set,
        bindless_set,
        ray_set,
        extent,
        slot,
        count,
    } = args;
    let want_rt = shadow.settings.enabled
        && count > 0
        && shadow.settings.backend == ShadowBackend::RayTraced;
    let rt_active = want_rt && shadow.gpu.rt_supported() && ray_set.is_some();
    shadow.gpu.set_rt_active(rt_active);

    let (targets, pipeline, build_pass, screen_pass) = shadow.gpu.prepare_parts_mut();
    let init_mask = targets.take_uninitialized_mask();
    let shadow_set = targets.frame_set(slot);
    let instance_set = instances.frame_set(slot);

    let (passes, outcome) = if !shadow.settings.enabled {
        (None, SegmentOutcome::Disabled("ShadowSettings.enabled=false"))
    } else if count == 0 {
        (None, SegmentOutcome::AutoSkipped("空场"))
    } else if rt_active {
        (None, SegmentOutcome::AutoSkipped("RT 太阳阴影后端接管"))
    } else if plan.dirty_mask == 0 {
        let reason = if plan.static_skipped {
            "静态缓存跳过"
        } else {
            "无脏级联"
        };
        (None, SegmentOutcome::AutoSkipped(reason))
    } else {
        let mask_cascades = shadow.settings.mask_cascades.clamp(1, MAX_MASK_CASCADES as u32);
        let backface_culling = shadow.settings.backface_culling;
        (
            Some(ShadowPasses {
                build: build_pass.draw(ShadowBuildParams {
                    count,
                    compact: targets.compact(),
                    dirty_mask: plan.dirty_mask,
                    mask_cascades,
                    min_caster_texels: shadow.settings.min_caster_texels,
                    backface_culling,
                    counts: targets.counts(slot),
                    counts_readback: targets.counts_readback(slot),
                }),
                write: ShadowWriteDraw {
                    pipeline: pipeline.rec_for(backface_culling),
                    double_sided_pipeline: backface_culling.then(|| pipeline.cull_none_rec()),
                    mask_pipeline: pipeline.mask_rec(),
                    instance_set,
                    bindless_set,
                    views: targets.cascade_views(plan.c0_layer),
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
                    dirty_mask: plan.dirty_mask,
                    mask_cascades,
                    vertex_buffer: pool
                        .vertex_buffer()
                        .ok_or_fatal("shadow 输入在场行非空但顶点池缺席——状态矛盾")?,
                    index_buffer: pool
                        .index_buffer()
                        .ok_or_fatal("shadow 输入在场行非空但索引池缺席——状态矛盾")?,
                },
            }),
            SegmentOutcome::Recorded,
        )
    };

    let mask_targets = targets.mask_targets();
    let screen_outcome = SegmentOutcome::gate(
        shadow.settings.enabled,
        "ShadowSettings.enabled=false",
        count > 0,
        "空场",
    );
    let (screen_shadow, composite_mask_set) = if screen_outcome != SegmentOutcome::Recorded {
        (None, mask_targets.dummy_set())
    } else {
        let denoise = shadow.settings.denoise;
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
            denoise_pipeline: screen_pass.denoise_rec(),
            frame_set,
            gbuffer_set,
            shadow_set,
            extent,
            raw_image: mask_targets.raw_image(slot),
            raw_view: mask_targets.raw_view(slot),
            raw_set: mask_targets.raw_set(slot),
            final_image: mask_targets.final_image(slot),
            final_view: mask_targets.final_view(slot),
            denoise,
        };
        let mask_set = if denoise {
            mask_targets.final_set(slot)
        } else {
            mask_targets.raw_set(slot)
        };
        (Some(draw), mask_set)
    };

    Ok(ShadowFramePrepared {
        draw: ShadowFrameDraw {
            passes,
            screen_shadow,
            set: shadow_set,
            composite_mask_set,
            depth_array_image: targets.depth_array_image(),
            c0_layer: plan.c0_layer,
            init_mask,
        },
        depth_outcome: outcome,
        screen_outcome,
    })
}
