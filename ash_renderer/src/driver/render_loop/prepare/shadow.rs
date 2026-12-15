//! 级联阴影的帧侧单元：取用束（ShadowInput）、稳定级联拟合 + 缓存调度 + UBO 写入，
//! 以及 shadow 录制束组装（shadow_frame_draw）。

use bevy::{ecs::system::SystemParam, prelude::*};

use crate::{
    common::error_syntax::{OptionTierExt, ResultTierExt},
    render::{
        cascade_matrices, pack_shadow_uniforms, DescSet, InstanceTable, MeshPool, SegmentOutcome,
        ShadowBuildParams, ShadowCascadeInput, ShadowCascades, ShadowFrameDraw, ShadowGpu,
        ShadowPasses, ShadowScheduleInput, ShadowSettings, ShadowUniformsData, ShadowWriteDraw,
        MAX_MASK_CASCADES, SHADOW_FAR_MAP_SIZE, SHADOW_MAP_SIZE,
    },
};

use crate::driver::view::{FrameLight, FrameView};

/// 级联阴影：自治 GPU 包 + 运行期设置。
#[derive(SystemParam)]
pub(in crate::driver) struct ShadowInput<'w> {
    pub(in crate::driver) gpu: ResMut<'w, ShadowGpu>,
    pub(in crate::driver) settings: Res<'w, ShadowSettings>,
}

/// 帧备料期调度结果（传给 `shadow_frame_draw` 决定本帧录制哪些级联）。
#[derive(Clone, Copy)]
pub(in crate::driver) struct ShadowPlan {
    pub(in crate::driver) dirty_mask: u8,
    pub(in crate::driver) static_skipped: bool,
}

impl ShadowInput<'_> {
    /// 计算稳定级联拟合、推进缓存/错帧调度并写入本帧槽 shadow UBO。
    #[allow(clippy::too_many_arguments)]
    pub(in crate::driver) fn prepare_ubo(
        &mut self,
        slot: usize,
        view: &FrameView,
        light: &FrameLight,
        scene_aabb: Option<(Vec3, Vec3)>,
        scene_clean: bool,
        count: u32,
        depth_clamp_enabled: bool,
    ) -> Result<ShadowPlan, BevyError> {
        let preset = self.settings.preset();
        let dir_to_light = Vec3::from_slice(&light.dir_to_light[..3]);
        let map_sizes = [
            SHADOW_MAP_SIZE,
            SHADOW_MAP_SIZE,
            SHADOW_MAP_SIZE,
            SHADOW_FAR_MAP_SIZE,
        ];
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
                map_sizes,
                depth_clamp_enabled,
            }),
            None => ShadowCascades::identity(),
        };

        let (cam_pos, cam_forward, fov, aspect) = match view.camera {
            Some(cam) => (cam.pos, cam.forward(), cam.fov, cam.aspect_ratio),
            None => (Vec3::ZERO, Vec3::NEG_Z, 1.0, 16.0 / 9.0),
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
            map_size: SHADOW_MAP_SIZE as f32,
            enabled: f32::from(self.settings.enabled),
            texel_world: std::array::from_fn(|c| eff[c].texel_world),
            inv_span: std::array::from_fn(|c| eff[c].inv_span),
        };
        self.gpu
            .targets_mut()
            .ubo(slot)
            .write(0, &pack_shadow_uniforms(&uniform))
            .or_fatal("shadow UBO 写失败，渲染链无法继续")?;

        Ok(ShadowPlan {
            dirty_mask: decision.dirty_mask,
            static_skipped: decision.static_skipped,
        })
    }
}

/// 一帧 shadow 录制束 + 自报追踪（命令组装段与深度 pass 同门）。
pub(in crate::driver) fn shadow_frame_draw(
    shadow: &mut ShadowInput,
    plan: ShadowPlan,
    instances: &InstanceTable,
    pool: &MeshPool,
    bindless_set: DescSet,
    slot: usize,
    count: u32,
) -> Result<(ShadowFrameDraw, SegmentOutcome), BevyError> {
    let (targets, pipeline, build_pass) = shadow.gpu.prepare_parts_mut();
    let init_mask = targets.take_uninitialized_mask();
    let (passes, outcome) = if !shadow.settings.enabled {
        (None, SegmentOutcome::Disabled("ShadowSettings.enabled=false"))
    } else if count == 0 {
        (None, SegmentOutcome::AutoSkipped("空场"))
    } else if plan.dirty_mask == 0 {
        let reason = if plan.static_skipped {
            "静态缓存跳过"
        } else {
            "无脏级联"
        };
        (None, SegmentOutcome::AutoSkipped(reason))
    } else {
        let mask_cascades = shadow.settings.mask_cascades.clamp(1, MAX_MASK_CASCADES as u32);
        (
            Some(ShadowPasses {
                build: build_pass.draw(ShadowBuildParams {
                    count,
                    compact: targets.compact(),
                    dirty_mask: plan.dirty_mask,
                    mask_cascades,
                    min_caster_texels: shadow.settings.min_caster_texels,
                    counts: targets.counts(slot),
                    counts_readback: targets.counts_readback(slot),
                }),
                write: ShadowWriteDraw {
                    pipeline: pipeline.rec_for(shadow.settings.backface_culling),
                    mask_pipeline: pipeline.mask_rec(),
                    instance_set: instances.frame_set(slot),
                    bindless_set,
                    views: std::array::from_fn(|c| targets.map_view(c)),
                    commands: std::array::from_fn(|c| targets.command(slot, c)),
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
    Ok((
        ShadowFrameDraw {
            passes,
            set: targets.frame_set(slot),
            images: std::array::from_fn(|c| targets.map_image(c)),
            init_mask,
        },
        outcome,
    ))
}
