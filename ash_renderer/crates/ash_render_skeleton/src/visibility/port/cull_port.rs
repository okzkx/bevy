//! 视锥与遮挡标记环控制面：`cull_stats` 全量读回与 `draw_stats` 按需可见计数。

use bevy::prelude::World;

use ash_render_core::core::device::context::Context;
use ash_render_core::core::port_error::{port_internal, port_res, PortError};
use ash_render_core::resident::tables::instance_table::InstanceTable;

use super::super::config::{
    CullDiagnostics, CullSettings, OcclusionDiagnostics, OcclusionFallback, OcclusionSettings,
};

/// 视锥 + 遮挡标记环 GPU 读回快照（按调用方传入的实例槽号顺序给出 GPU 可见标记）。
pub struct CullMarksSnapshot {
    pub enabled: bool,
    pub bound: u32,
    pub marks_frame: usize,
    pub gpu_visible_per_slot: Vec<bool>,
    pub occlusion_settings_enabled: bool,
    pub occlusion_dispatched: bool,
    pub occlusion_fallback: Option<&'static str>,
    pub occlusion_visible: u32,
    pub occ_marks_frame: usize,
}

/// 读回视锥标记环与遮挡标记环中指定实例槽的可见状态。
///
/// # Errors
/// 资源缺席或显存回读/越界失败。
pub fn read_cull_and_occlusion_marks(
    world: &mut World,
    slots: &[u32],
) -> Result<CullMarksSnapshot, PortError> {
    let (marks_frame, bound, enabled) = {
        let diag = port_res::<CullDiagnostics>(world)?;
        let settings = port_res::<CullSettings>(world)?;
        (diag.marks_frame, diag.bound, settings.enabled)
    };
    let occ_marks_frame = port_res::<OcclusionDiagnostics>(world)?.marks_frame;
    let max_slot = slots.iter().copied().max().map_or(0, |s| s as usize + 1);
    let read_count = max_slot.max(bound as usize);
    let (gpu_marks, occ_marks) = {
        let ctx = port_res::<Context>(world)?;
        let tables = port_res::<InstanceTable>(world)?;
        let marks = tables
            .readback_marks(ctx, marks_frame, read_count)
            .map_err(port_internal("标记环回读失败"))?;
        let occ = tables
            .readback_occ_marks(ctx, occ_marks_frame, read_count)
            .map_err(port_internal("遮挡标记环回读失败"))?;
        (marks, occ)
    };
    let mut gpu_visible_per_slot = Vec::with_capacity(slots.len());
    for &slot in slots {
        let vis = gpu_marks
            .get(slot as usize)
            .copied()
            .ok_or_else(|| PortError::Internal(format!("标记环读回越界：槽 {slot}")))?
            == 1;
        gpu_visible_per_slot.push(vis);
    }

    let mut occlusion_visible = 0u32;
    for &slot in slots {
        let occ = occ_marks
            .get(slot as usize)
            .copied()
            .ok_or_else(|| PortError::Internal(format!("遮挡标记环读回越界：槽 {slot}")))?;
        if occ == 1 {
            occlusion_visible += 1;
        }
    }

    let (occlusion_settings_enabled, occlusion_dispatched, occlusion_fallback) = {
        let diag = port_res::<OcclusionDiagnostics>(world)?;
        let settings = port_res::<OcclusionSettings>(world)?;
        (
            settings.enabled,
            diag.dispatched,
            diag.fallback.map(OcclusionFallback::as_str),
        )
    };

    Ok(CullMarksSnapshot {
        enabled,
        bound,
        marks_frame,
        gpu_visible_per_slot,
        occlusion_settings_enabled,
        occlusion_dispatched,
        occlusion_fallback,
        occlusion_visible,
        occ_marks_frame,
    })
}

/// 按需从 GPU `marks` 环回读并统计给定在场槽集合中的可见数量（供面板关闭态的 `draw_stats` 按需查询）。
///
/// # Errors
/// 显存回读失败。
pub fn sample_cull_visible_count(
    ctx: &Context,
    tables: &InstanceTable,
    marks_frame: usize,
    bound: u32,
    live_slots: &[u32],
) -> Result<u32, PortError> {
    if live_slots.is_empty() {
        return Ok(0);
    }
    let max_slot = live_slots.iter().copied().max().map_or(0, |s| s as usize + 1);
    let read_count = max_slot.max(bound as usize);
    let marks = tables
        .readback_marks(ctx, marks_frame, read_count)
        .map_err(port_internal("按需回读视锥标记环失败"))?;
    let mut visible = 0u32;
    for &slot in live_slots {
        if marks.get(slot as usize).copied() == Some(1) {
            visible += 1;
        }
    }
    Ok(visible)
}
