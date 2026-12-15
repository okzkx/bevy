//! 可见性链宿主侧薄壳：提取 ECS 设置/诊断账面，转发至 [`VisibilityGpu::prepare`]。
//! 门控裁决、push 打包与按需诊断回读均收拢在 `crate::render::passes::visibility`。

use bevy::{ecs::system::SystemParam, prelude::*};

use crate::{
    common::error_syntax::ResultTierExt,
    render::{
        visibility_prep::{VisibilityDiagnosticsMut, VisibilityPrepareInput, VisibilityPrepared},
        CullDiagnostics, CullSettings, IndirectStats, InstanceTable, LodDiagnostics, LodSettings,
        OcclusionDiagnostics, OcclusionSettings, VisibilityGpu,
    },
};

use crate::driver::render_loop::frame_input::PassFrame;

/// 可见性链宿主取用束：自治 GPU 包 + 视锥/遮挡/LOD 设置 + 四张诊断账面。
#[derive(SystemParam)]
pub(in crate::driver) struct VisibilityInput<'w> {
    pub(in crate::driver) gpu: ResMut<'w, VisibilityGpu>,
    pub(in crate::driver) cull_settings: Res<'w, CullSettings>,
    pub(in crate::driver) cull_diag: ResMut<'w, CullDiagnostics>,
    pub(in crate::driver) occlusion_settings: Res<'w, OcclusionSettings>,
    pub(in crate::driver) occlusion_diag: ResMut<'w, OcclusionDiagnostics>,
    pub(in crate::driver) lod_settings: Res<'w, LodSettings>,
    pub(in crate::driver) lod_diag: ResMut<'w, LodDiagnostics>,
    pub(in crate::driver) indirect_stats: ResMut<'w, IndirectStats>,
}

/// 准备本帧视锥/遮挡/LOD/indirect 录制束与追踪结果（转发至 [`VisibilityGpu::prepare`]）。
pub(in crate::driver) fn prepare_visibility(
    pf: &PassFrame,
    vis: &mut VisibilityInput,
    camera_pose: Option<(Vec3, Quat)>,
    walk_rows: usize,
    pending_rows: usize,
    instances: &mut InstanceTable,
) -> Result<VisibilityPrepared, BevyError> {
    let input = VisibilityPrepareInput {
        slot: pf.slot,
        bound: pf.bound,
        view_proj: pf.view_proj,
        screen: pf.screen,
        camera_pose,
        live: pf.live,
        walk_rows,
        pending_rows,
        cull: *vis.cull_settings,
        occlusion: *vis.occlusion_settings,
        lod: *vis.lod_settings,
    };
    let mut diags = VisibilityDiagnosticsMut {
        cull: &mut vis.cull_diag,
        occlusion: &mut vis.occlusion_diag,
        lod: &mut vis.lod_diag,
        indirect: &mut vis.indirect_stats,
    };
    vis.gpu
        .prepare(&input, instances, &mut diags)
        .or_fatal("可见性链帧备料失败，渲染链无法继续")
}
