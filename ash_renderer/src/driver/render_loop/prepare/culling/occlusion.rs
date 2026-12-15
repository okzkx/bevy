use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::common::error_syntax::{OnceLog, ResultTierExt};
use crate::render::{
    InstanceTable, OcclusionDiagnostics, OcclusionDraw, OcclusionSettings, OcclusionVerdict,
    Prepared, VisibilityGpu,
};
pub(crate) use crate::render::OcclusionGate;

use crate::driver::render_loop::frame_input::PassFrame;
use crate::driver::ring::count_marked;

/// Hi-Z 遮挡：开关 + 诊断账面；管线与金字塔归 [`VisibilityGpu`]。
#[derive(SystemParam)]
pub(crate) struct OcclusionInput<'w> {
    pub(crate) settings: Res<'w, OcclusionSettings>,
    pub(crate) diag: ResMut<'w, OcclusionDiagnostics>,
}

/// 准备本帧遮挡剔除录制输入与自报追踪：由 [`OcclusionVerdict`] 统一裁决 fallback 与追踪结果。
pub(crate) fn create_occlusion_draw(
    pf: &PassFrame,
    visibility: &VisibilityGpu,
    occlusion: &mut OcclusionInput,
    cull_enabled: bool,
    camera_jumped: bool,
    instances: &mut InstanceTable,
    first: &mut OnceLog,
) -> Result<Prepared<OcclusionDraw>, BevyError> {
    let bound = pf.bound;
    let hiz = visibility.hiz();
    let verdict = OcclusionVerdict::judge(
        occlusion.settings.enabled,
        cull_enabled,
        bound,
        hiz.ready(),
        camera_jumped,
    );
    let dispatch = match verdict {
        OcclusionVerdict::Dispatch => {
            first.log(|| info!(
                "Hi-Z 遮挡测试 dispatch 首跑（复用视锥 compute 链）：bound {bound}，\
                 组 {}，金字塔 {} 级（80B push：view_proj+screen+bound；b3=视锥∧遮挡，b6 遮挡独立标记）",
                bound.div_ceil(64),
                hiz.levels(),
            ));
            Some(visibility.occlusion().draw(
                &pf.view_proj,
                pf.screen,
                bound,
                hiz.occlusion_set(pf.slot),
            ))
        }
        OcclusionVerdict::Skip(_) => None,
    };
    let visible = if bound == 0 {
        0
    } else if dispatch.is_some() {
        let marks = instances
            .read_diag_occ_marks(pf.slot, bound)
            .or_fatal("遮挡标记环异步诊断读数失败，渲染链无法继续")?;
        count_marked(&marks, pf.live)
    } else {
        pf.live.len() as u32
    };
    let diag = &mut occlusion.diag;
    diag.enabled = occlusion.settings.enabled;
    diag.dispatched = dispatch.is_some();
    diag.fallback = verdict.fallback();
    diag.bound = bound;
    diag.marks_frame = pf.slot;
    diag.rows_compared = pf.live.len();
    diag.occlusion_visible_count = visible;
    Ok(Prepared {
        draw: dispatch,
        outcome: verdict.trace_outcome(),
    })
}
