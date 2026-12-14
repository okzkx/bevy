//! indirect 命令组装的帧侧单元：取用束（IndirectInput）与录制输入准备
//!（create_indirect_draw）。build_indirect compute 与图形侧一次
//! cmd_draw_indexed_indirect 在 [`crate::render::passes::visibility::indirect`]。

use bevy::{ecs::system::SystemParam, prelude::*};

use crate::{
    common::error_syntax::{OnceLog, ResultTierExt},
    render::{
        IndirectDraw, IndirectStats, Prepared, SegmentOutcome, VisibilityGpu, INDIRECT_COMMAND_SIZE,
    },
};

/// indirect 命令组装：诊断账面（只进计量）；GPU 管线归 [`VisibilityGpu`]。
#[derive(SystemParam)]
pub(in crate::driver) struct IndirectInput<'w> {
    pub(in crate::driver) stats: ResMut<'w, IndirectStats>,
}

/// 准备本帧 indirect 命令组装录制输入与自报追踪：在场行数 = GPU 命令条数（来自账本，非可见集
/// 回读）；空场 = None，场景绘制整段跳过。诊断读数只进计量。
pub(in crate::driver) fn create_indirect_draw(
    visibility: &VisibilityGpu,
    indirect: &mut IndirectInput,
    count: u32,
    visible: u32,
    walk_rows: usize,
    pending_rows: usize,
    first: &mut OnceLog,
) -> Result<Prepared<IndirectDraw>, BevyError> {
    let dispatch = if count > 0 {
        first.log(|| {
            info!(
                "indirect 提交首跑：在场行 {count}，命令环 {}B/条，\
             图形侧一次 cmd_draw_indexed_indirect（图形 push range 归零，firstInstance 携带槽号）",
                INDIRECT_COMMAND_SIZE,
            )
        });
        Some(
            visibility
                .indirect()
                .draw(count)
                .or_fatal("indirect dispatch 输入组装失败，渲染链无法继续")?,
        )
    } else {
        None
    };
    let stats = &mut indirect.stats;
    stats.draw_calls_recorded = u32::from(count > 0);
    stats.command_count = count;
    stats.zero_instance_count = count - visible;
    stats.walk_rows = walk_rows;
    stats.pending_rows = pending_rows;
    let outcome = if dispatch.is_some() {
        SegmentOutcome::Recorded
    } else if count == 0 {
        SegmentOutcome::AutoSkipped("空场（0 个对象）")
    } else {
        SegmentOutcome::Unknown("宿主未生成本帧命令")
    };
    Ok(Prepared {
        draw: dispatch,
        outcome,
    })
}
