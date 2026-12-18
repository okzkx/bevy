//! 光源 3D Gizmo 与选中物体描边远程读写协议壳：
//! `light_gizmo_get` / `light_gizmo_set`、`outline_get` / `outline_set`。

use ash_macros::system;
use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use crate::remote::common::params::{parse_params, port_err};
use crate::render::debug_draw_port::{
    apply_light_gizmo_patch, apply_outline_patch, read_light_gizmo_snapshot, read_outline_snapshot,
    LightGizmoPatch, LightGizmoSnapshot, OutlinePatch, OutlineSnapshot,
};

fn snapshot_to_json(snap: LightGizmoSnapshot) -> Value {
    let s = snap.settings;
    let st = snap.stats;
    json!({
        "enabled": s.enabled,
        "show_directional": s.show_directional,
        "show_point": s.show_point,
        "show_spot": s.show_spot,
        "show_emissive": s.show_emissive,
        "show_range": s.show_range,
        "show_badges": s.show_badges,
        "occluded_alpha": s.occluded_alpha,
        "emissive_power_threshold_ratio": s.emissive_power_threshold_ratio,
        "emissive_min_power": s.emissive_min_power,
        "stats": {
            "directional_count": st.directional_count,
            "point_count": st.point_count,
            "spot_count": st.spot_count,
            "emissive_total": st.emissive_total,
            "emissive_shown": st.emissive_shown,
            "emissive_max_power": st.emissive_max_power,
            "line_segments": st.line_segments,
            "line_vertices": st.line_vertices,
            "truncated": st.truncated,
            "gpu_buffer_bytes": st.gpu_buffer_bytes,
            "badges_drawn": snap.badges_drawn,
        },
    })
}

/// `ash_renderer/light_gizmo_get`：只读查询当前光源 3D Gizmo 配置与每帧统计。
#[system]
pub(crate) fn light_gizmo_get(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let snap = read_light_gizmo_snapshot(world).map_err(port_err)?;
    Ok(snapshot_to_json(snap))
}

/// `ash_renderer/light_gizmo_set`：部分修改光源 3D Gizmo 配置（与调试面板同源）。
#[system]
pub(crate) fn light_gizmo_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let patch: LightGizmoPatch = match params {
        Some(v) => parse_params(Some(v), "params 格式无效")?,
        None => LightGizmoPatch::default(),
    };
    let snap = apply_light_gizmo_patch(patch, world).map_err(port_err)?;
    Ok(snapshot_to_json(snap))
}

fn outline_to_json(snap: OutlineSnapshot) -> Value {
    let s = snap.settings;
    let st = snap.stats;
    json!({
        "enabled": s.enabled,
        "width_px": s.width_px,
        "color_srgb": s.color_srgb,
        "occluded_alpha": s.occluded_alpha,
        "stats": {
            "active": st.active,
            "drawn_primitives": st.drawn_primitives,
            "mask_gpu_bytes": st.mask_gpu_bytes,
        },
    })
}

/// `ash_renderer/outline_get`：只读查询选中物体外轮廓设置与每帧统计。
#[system]
pub(crate) fn outline_get(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let snap = read_outline_snapshot(world).map_err(port_err)?;
    Ok(outline_to_json(snap))
}

/// `ash_renderer/outline_set`：部分修改选中物体外轮廓开关、线宽、颜色与遮挡透明度。
#[system]
pub(crate) fn outline_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let patch: OutlinePatch = match params {
        Some(v) => parse_params(Some(v), "params 格式无效")?,
        None => OutlinePatch::default(),
    };
    let snap = apply_outline_patch(patch, world).map_err(port_err)?;
    Ok(outline_to_json(snap))
}
