//! 光源 3D Gizmo、选中物体描边与视口坐标盘远程读写协议壳：
//! `light_gizmo_get` / `light_gizmo_set`、`outline_get` / `outline_set`、
//! `axis_gizmo_get` / `axis_gizmo_set`。

use ash_macros::system;
use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use crate::common::params::{parse_params, parse_params_or_default, port_err};
use ash_render_base::debug_draw_port::{
    apply_light_gizmo_patch, apply_outline_patch, read_light_gizmo_snapshot, read_outline_snapshot,
    LightGizmoPatch, LightGizmoSnapshot, OutlinePatch, OutlineSnapshot,
};
use ash_scene::AxisGizmoSettings;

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

/// `ash_renderer/light_gizmo_set`：部分修改光源 3D Gizmo 配置。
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

#[derive(serde::Deserialize, Default)]
struct AxisGizmoPatch {
    show_camera: Option<bool>,
    show_light: Option<bool>,
}

pub(crate) fn axis_gizmo_json(s: AxisGizmoSettings) -> Value {
    json!({
        "show_camera": s.show_camera,
        "show_light": s.show_light,
    })
}

/// `ash_renderer/axis_gizmo_get`：只读查询右上角视口坐标盘与光方向辅助盘显隐状态。
#[system]
pub(crate) fn axis_gizmo_get(In(_params): In<Option<Value>>, world: &World) -> BrpResult {
    let s = world
        .get_resource::<AxisGizmoSettings>()
        .copied()
        .unwrap_or_default();
    Ok(axis_gizmo_json(s))
}

/// `ash_renderer/axis_gizmo_set`：修改右上角视口坐标盘与光方向辅助盘显隐状态。
#[system]
pub(crate) fn axis_gizmo_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let patch: AxisGizmoPatch = parse_params_or_default(params)?;
    let mut settings = world
        .get_resource_mut::<AxisGizmoSettings>()
        .ok_or_else(|| bevy_remote::BrpError::internal("资源缺席：AxisGizmoSettings"))?;
    if let Some(v) = patch.show_camera {
        settings.show_camera = v;
    }
    if let Some(v) = patch.show_light {
        settings.show_light = v;
    }
    Ok(axis_gizmo_json(*settings))
}
