//! 级联阴影的帧侧单元：取用束（ShadowInput）、shadow UBO 写入（级联拟合落账）与
//! shadow 录制束组装（shadow_frame_draw）。depth-only 管线与
//! 命令组装 compute 在 [`crate::render::passes::shadow`]。

use bevy::{ecs::system::SystemParam, math::Mat4, prelude::*};

use crate::{
    common::error_syntax::{OptionTierExt, ResultTierExt},
    render::{
        cascade_matrices, frustum_planes, pack_shadow_uniforms, DescSet, InstanceTable, MeshPool,
        SegmentOutcome, ShadowCascadeInput, ShadowCascades, ShadowFrameDraw, ShadowGpu,
        ShadowPasses, ShadowSettings, ShadowUniformsData, ShadowWriteDraw, MAX_MASK_CASCADES,
        SHADOW_CASCADES, SHADOW_MAP_SIZE,
    },
};

use crate::driver::view::{FrameLight, FrameView};

/// 级联阴影：自治 GPU 包 + 开关。
#[derive(SystemParam)]
pub(in crate::driver) struct ShadowInput<'w> {
    pub(in crate::driver) gpu: ResMut<'w, ShadowGpu>,
    pub(in crate::driver) settings: Res<'w, ShadowSettings>,
}

impl ShadowInput<'_> {
    /// shadow UBO：级联矩阵（log 分割拟合）+ 四×六平面（cull 内联标记与 shadow_stats
    /// CPU 参照同源）+ 分割带/相机基（composite 选级联）。相机缺席帧 = identity 矩阵。
    pub(in crate::driver) fn write_ubo(
        &mut self,
        slot: usize,
        view: &FrameView,
        light: &FrameLight,
        scene_aabb: Option<(Vec3, Vec3)>,
    ) -> Result<(), BevyError> {
        let fit = match view.camera {
            Some(cam) => cascade_matrices(&ShadowCascadeInput {
                inv_view_proj: view.inv_view_proj,
                camera_pos: cam.pos,
                camera_forward: cam.forward(),
                near: cam.near,
                dir_to_light: Vec3::from_slice(&light.dir_to_light[..3]),
                scene_aabb,
            }),
            None => ShadowCascades {
                view_proj: [Mat4::IDENTITY; SHADOW_CASCADES],
                splits: [f32::INFINITY; SHADOW_CASCADES],
                texel_world: [1.0; SHADOW_CASCADES],
                inv_span: [0.0; SHADOW_CASCADES],
            },
        };
        let cascade_planes = fit.view_proj.map(|m| frustum_planes(&m));
        let uniform = ShadowUniformsData {
            cascade_view_proj: fit.view_proj,
            planes: std::array::from_fn(|i| cascade_planes[i / 6][i % 6]),
            splits: fit.splits,
            camera_forward: view
                .camera
                .map(|c| c.forward().extend(0.0).to_array())
                .unwrap_or([0.0; 4]),
            camera_pos: view.camera_pos4(),
            map_size: SHADOW_MAP_SIZE as f32,
            enabled: f32::from(self.settings.enabled),
            texel_world: fit.texel_world,
            inv_span: fit.inv_span,
        };
        self.gpu
            .targets_mut()
            .ubo(slot)
            .write(0, &pack_shadow_uniforms(&uniform))
            .or_fatal("shadow UBO 写失败，渲染链无法继续")
    }
}

/// 一帧 shadow 录制束 + 自报追踪（命令组装段与深度 pass 同门）。
pub(in crate::driver) fn shadow_frame_draw(
    shadow: &mut ShadowInput,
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
    } else {
        let dirty_mask = (1u8 << SHADOW_CASCADES) - 1;
        (
            Some(ShadowPasses {
                build: build_pass.draw(
                    count,
                    targets.compact(),
                    targets.counts(slot),
                    targets.counts_readback(slot),
                ),
                write: ShadowWriteDraw {
                    pipeline: pipeline.rec(),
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
                    dirty_mask,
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
