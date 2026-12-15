//! GPU LOD 选档的帧侧单元：取用束（LodInput）与录制输入准备（create_lod_draw）。
//! 选档 compute 与迟滞判据在 [`crate::render::passes::visibility::lod`]。

use bevy::{ecs::system::SystemParam, prelude::*};

use crate::{
    common::error_syntax::{OnceLog, ResultTierExt},
    render::{
        InstanceTable, LodDiagnostics, LodDraw, LodSettings, Prepared, SegmentOutcome,
        VisibilityGpu, MAX_LOD_LEVELS,
    },
};

use crate::driver::render_loop::frame_input::PassFrame;

/// GPU LOD 选档：开关与判据参数 + 诊断账面；GPU 管线归 [`VisibilityGpu`]。
#[derive(SystemParam)]
pub(in crate::driver) struct LodInput<'w> {
    pub(in crate::driver) settings: Res<'w, LodSettings>,
    pub(in crate::driver) diag: ResMut<'w, LodDiagnostics>,
}

/// 准备本帧 GPU LOD 选档录制输入与自报追踪：开关决定 compute dispatch 或 GPU 侧档位环填 0
/// （最细档）。诊断读数取两帧前异步镜像（零停顿）。
pub(in crate::driver) fn create_lod_draw(
    pf: &PassFrame,
    visibility: &VisibilityGpu,
    lod: &mut LodInput,
    instances: &mut InstanceTable,
    first: &mut OnceLog,
) -> Result<Prepared<LodDraw>, BevyError> {
    let bound = pf.bound;
    let dispatch = if lod.settings.enabled && bound > 0 {
        first.log(|| {
            info!(
                "GPU LOD 选档 dispatch 首跑（复用视锥 compute 链）：bound {bound}，\
             组 {}，{MAX_LOD_LEVELS} 档（96B push：view_proj+screen+bound+threshold+hysteresis；\
             b7 变体表按档直址，b8 档位环 = 迟滞状态）",
                bound.div_ceil(64),
            )
        });
        Some(visibility.lod().draw(
            &pf.view_proj,
            pf.screen,
            bound,
            lod.settings.threshold_px,
            lod.settings.hysteresis,
        ))
    } else {
        None
    };
    if bound > 0 {
        let mut counts = [0u32; MAX_LOD_LEVELS as usize];
        if dispatch.is_some() {
            let levels = instances
                .read_diag_lod_levels(pf.slot, bound)
                .or_fatal("LOD 档位环异步诊断读数失败，渲染链无法继续")?;
            for slot in pf.live {
                let Some(&level) = levels.get(*slot as usize) else {
                    continue;
                };
                let index = (level as usize).min(counts.len() - 1);
                counts[index] += 1;
            }
        } else {
            counts[0] = pf.live.len() as u32;
        }
        lod.diag.enabled = lod.settings.enabled;
        lod.diag.dispatched = dispatch.is_some();
        lod.diag.bound = bound;
        lod.diag.level_counts = counts;
        lod.diag.rows_compared = pf.live.len();
        lod.diag.marks_frame = pf.slot;
    }
    let outcome = if !lod.settings.enabled {
        SegmentOutcome::Disabled("LodSettings.enabled=false（GPU 填最细档）")
    } else if dispatch.is_some() {
        SegmentOutcome::Recorded
    } else {
        SegmentOutcome::AutoSkipped("空场（0 个对象）")
    };
    Ok(Prepared {
        draw: dispatch,
        outcome,
    })
}
