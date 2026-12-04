use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::common::error_syntax::{OnceLog, ResultTierExt};
use crate::render::{
    frustum_planes, CullDiagnostics, CullDraw, CullPass, CullSettings, InstanceTable, MARK_SIZE,
};

use crate::driver::render_loop::frame_input::PassFrame;
use crate::driver::ring::{count_marked, fill_u32, read_ring};

/// 视锥剔除：compute 管线 + 开关（egui/BRP 写，AshDriverPlugin 恒插入）+ 诊断账面。
#[derive(SystemParam)]
pub(crate) struct FrustumCullInput<'w> {
    pub(crate) pass: Res<'w, CullPass>,
    pub(crate) settings: Res<'w, CullSettings>,
    pub(crate) diag: ResMut<'w, CullDiagnostics>,
}

/// 准备本帧视锥剔除录制输入：主视图或阴影开启时生成 dispatch，否则 host 填全可见。
/// 诊断读数只进计量；返回 (录制输入, 在场行可见数)。
pub(crate) fn create_frustum_cull_draw(
    pf: &PassFrame,
    frustum_cull: &mut FrustumCullInput,
    shadow_enabled: bool,
    instances: &mut InstanceTable,
    first: &mut OnceLog,
) -> Result<(Option<CullDraw>, u32), BevyError> {
    let bound = pf.bound;
    if bound == 0 {
        return Ok((None, 0));
    }
    // shadow 开启时剔除 dispatch 也要产出 shadow 标记，两侧全关才可跳过。主视图开关随
    // push 进 shader：关 = marks 恒写 1，不覆盖下方 host 全可见填充的语义
    let draw = (frustum_cull.settings.enabled || shadow_enabled).then(|| {
        first.log(|| {
            info!(
                "视锥剔除 dispatch 首跑：bound {bound}，组 {}，平面随 112B push 进 compute",
                bound.div_ceil(64),
            )
        });
        frustum_cull.pass.draw(
            &frustum_planes(&pf.view_proj),
            bound,
            frustum_cull.settings.enabled,
        )
    });
    if !frustum_cull.settings.enabled {
        fill_u32(instances.mark_ring(pf.slot), bound as usize, 1)
            .or_fatal("剔除标记环全可见填充失败，渲染链无法继续")?;
    }
    let marks = read_ring(
        instances.mark_ring(pf.slot),
        bound as usize * MARK_SIZE as usize,
    )
    .or_fatal("剔除标记环读数失败，渲染链无法继续")?;
    let visible = count_marked(&marks, pf.live);
    frustum_cull.diag.enabled = frustum_cull.settings.enabled;
    frustum_cull.diag.bound = bound;
    frustum_cull.diag.marks_frame = pf.slot;
    frustum_cull.diag.rows_compared = pf.live.len();
    frustum_cull.diag.visible_count = visible;
    Ok((draw, visible))
}
