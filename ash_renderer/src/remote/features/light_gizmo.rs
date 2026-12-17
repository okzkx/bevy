//! 光源 3D Gizmo 远程读写协议壳：`light_gizmo_get` / `light_gizmo_set`。

use ash_macros::system;
use bevy::{prelude::*, remote::BrpResult};
use serde_json::{json, Value};

use crate::remote::common::params::{parse_params, port_err};
use crate::render::debug_draw_port::{
    apply_light_gizmo_patch, read_light_gizmo_snapshot, LightGizmoPatch, LightGizmoSnapshot,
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
