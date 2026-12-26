//! 外置编辑器按需聚合快照与版本心跳接口：`ash_renderer/editor_snapshot`。
//!
//! 单次 HTTP JSON-RPC 请求即可拿齐：
//! 1. 顶栏轻量版本心跳 `versions`（帧号、选区代数、3D 点选序号、场景重置代数、着色器重载代数、树代数、监控点数）；
//! 2. 顶栏高频摘要 `summary`（FPS、帧耗时、GPU 毫秒、录制段数、着色模式、场景路径与选中实体）；
//! 3. 按当前激活页签按需打包的 `sections` 区块，避免外置编辑器每 250ms 发起十余次并发轮询。

use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde::Deserialize;
use serde_json::{json, Value};

use ash_macros::system;

use ash_render_base::{
    debug_draw_port::{read_light_gizmo_snapshot, read_outline_snapshot},
    post_port::{read_auto_wb_snapshot, read_exposure_snapshot, read_tod_grade_snapshot},
    CullDiagnostics, IndirectStats, LodDiagnostics, OcclusionDiagnostics,
};
use ash_render_core::{
    FrameTrace, MonitorHistory, PerfLedger, RenderFeatureHost, RenderMode, ShaderReloadState,
};
use ash_render_features::{gi_port, shadow_port};
use ash_scene::{
    AxisGizmoSettings, SceneResetEpoch, SceneTreeCache, SelectedEntity, StreamingLoadProgress,
    VirtualCursorSettings, VirtualCursorState,
};

use crate::{
    census::{
        monitor::monitor_summary_json, pipeline_trace::pipeline_trace_json,
        shader_reload::serialize_state as shader_reload_state_json,
    },
    common::params::parse_params_or_default,
    edit::{
        mouse::virtual_cursor_json,
        scene::{camera_snapshot_json, sun_snapshot_json},
        selection::selection_snapshot_json,
    },
    features::{
        grading::{auto_wb_json, tod_grade_snapshot_json},
        light_gizmo::axis_gizmo_json,
        render_settings::exposure_json,
        render_settings_snapshot::render_settings_json,
        streaming::streaming_snapshot_json,
    },
};

#[derive(Deserialize, Default)]
struct EditorSnapshotParams {
    /// 需要额外打包的按需区块列表；空列表表示仅取轻量心跳 `versions` + `summary`。
    #[serde(default)]
    sections: Vec<String>,
    /// 可选顺手续租或释放 `CullDiagnostics` 远程诊断门控（`Some(>0)` 续租，`Some(<=0)` 立即关闭，`None` 不变）。
    #[serde(default)]
    renew_diag_lease_secs: Option<f32>,
}

fn build_versions(world: &World) -> Value {
    let frame_no = world
        .get_resource::<FrameTrace>()
        .map_or(0, FrameTrace::frame_no);
    let (selection_gen, viewport_pick_seq) = world
        .get_resource::<SelectedEntity>()
        .map_or((0, 0), |s| (s.generation(), s.viewport_pick_seq()));
    let scene_epoch = world
        .get_resource::<SceneResetEpoch>()
        .map_or(0, SceneResetEpoch::epoch);
    let shader_reload_gen = world
        .get_resource::<ShaderReloadState>()
        .map_or(0, |s| s.generation);
    let tree_gen = world
        .get_resource::<SceneTreeCache>()
        .map_or(0, SceneTreeCache::generation);
    let (history_len, history_seq) = world
        .get_resource::<MonitorHistory>()
        .map_or((0, 0), |h| (h.samples().len(), h.sample_seq()));
    json!({
        "frame_no": frame_no,
        "selection_gen": selection_gen,
        "viewport_pick_seq": viewport_pick_seq,
        "scene_epoch": scene_epoch,
        "shader_reload_gen": shader_reload_gen,
        "tree_gen": tree_gen,
        "history_len": history_len,
        "history_seq": history_seq,
    })
}

fn build_summary(world: &World) -> Value {
    let last_mon = world
        .get_resource::<MonitorHistory>()
        .and_then(|h| h.samples().back().copied());
    let last_perf = world.get_resource::<PerfLedger>().and_then(|p| p.latest());
    let trace = world.get_resource::<FrameTrace>();
    let render_mode = world
        .get_resource::<RenderMode>()
        .map(|m| m.label())
        .unwrap_or("filament");
    let stream = world.get_resource::<StreamingLoadProgress>();
    let selected = world.get_resource::<SelectedEntity>();
    json!({
        "fps": last_mon.map(|s| s.fps),
        "frame_wall_ms": last_perf.map(|s| s.frame_wall_ms),
        "cpu_total_ms": last_perf.map(|s| s.cpu_total_ms),
        "gpu_total_ms": last_perf.map(|s| s.gpu_total_ms),
        "recorded_count": trace.map_or(0, FrameTrace::recorded_count),
        "frame_no": trace.map_or(0, FrameTrace::frame_no),
        "render_mode": render_mode,
        "scene_path": stream.map(|s| s.scene_path.as_str()).unwrap_or(""),
        "streaming_active": stream.is_some_and(|s| s.active),
        "selected_entity": selected.and_then(|s| s.entity().map(|e| e.to_string())),
        "selected_light_slot": selected.and_then(SelectedEntity::light_slot),
    })
}

fn cull_diag_json(world: &World) -> Value {
    let cull = world
        .get_resource::<CullDiagnostics>()
        .copied()
        .unwrap_or_default();
    let occ = world
        .get_resource::<OcclusionDiagnostics>()
        .copied()
        .unwrap_or_default();
    let lod = world
        .get_resource::<LodDiagnostics>()
        .copied()
        .unwrap_or_default();
    let indirect = world
        .get_resource::<IndirectStats>()
        .copied()
        .unwrap_or_default();
    json!({
        "cull": {
            "enabled": cull.enabled,
            "bound": cull.bound,
            "visible_count": cull.visible_count,
            "rows_compared": cull.rows_compared,
            "marks_frame": cull.marks_frame,
            "panel_active": cull.panel_active,
            "remote_lease_active": cull.remote_lease_active(),
            "effective_panel_active": cull.effective_panel_active(),
            "live_sampled": cull.live_sampled,
        },
        "occlusion": {
            "enabled": occ.enabled,
            "dispatched": occ.dispatched,
            "fallback": format!("{:?}", occ.fallback),
            "bound": occ.bound,
            "occlusion_visible_count": occ.occlusion_visible_count,
            "rows_compared": occ.rows_compared,
            "marks_frame": occ.marks_frame,
        },
        "lod": {
            "enabled": lod.enabled,
            "dispatched": lod.dispatched,
            "bound": lod.bound,
            "level_counts": lod.level_counts,
            "rows_compared": lod.rows_compared,
            "marks_frame": lod.marks_frame,
        },
        "indirect": {
            "draw_calls_recorded": indirect.draw_calls_recorded,
            "command_count": indirect.command_count,
            "zero_instance_count": indirect.zero_instance_count,
            "walk_rows": indirect.walk_rows,
            "pending_rows": indirect.pending_rows,
        },
    })
}

fn perf_brief_json(world: &World) -> Value {
    let Some(perf) = world.get_resource::<PerfLedger>() else {
        return Value::Null;
    };
    let latest = perf.latest();
    json!({
        "latest": latest.map(|s| json!({
            "cpu_total_ms": s.cpu_total_ms,
            "frame_wall_ms": s.frame_wall_ms,
            "gpu_total_ms": s.gpu_total_ms,
            "gpu_compute_ms": s.gpu_compute_ms,
            "gpu_shadow_ms": s.gpu_shadow_ms,
            "gpu_gbuffer_ms": s.gpu_gbuffer_ms,
            "gpu_gi_ms": s.gpu_gi_ms,
            "gpu_ssao_ms": s.gpu_ssao_ms,
            "gpu_composite_ms": s.gpu_composite_ms,
            "gpu_ssr_ms": s.gpu_ssr_ms,
            "gpu_transparent_ms": s.gpu_transparent_ms,
            "gpu_hiz_ms": s.gpu_hiz_ms,
            "gpu_present_ms": s.gpu_present_ms,
        })),
    })
}

fn shadow_ui_json(world: &World) -> Value {
    let Some(snap) = world
        .get_resource::<RenderFeatureHost>()
        .and_then(shadow_port::ui_snapshot)
    else {
        return Value::Null;
    };
    json!({
        "map_size": snap.map_size,
        "depth_format": snap.depth_format,
        "depth_vram_bytes": snap.depth_vram_bytes,
        "rt_supported": snap.rt_supported,
        "rt_active": snap.rt_active,
        "cache": {
            "total_frames": snap.cache.total_frames,
            "static_skipped_frames": snap.cache.static_skipped_frames,
            "cascade_updates": snap.cache.cascade_updates,
            "cascade_skips": snap.cache.cascade_skips,
            "last_dirty_mask": snap.cache.last_dirty_mask,
        },
        "splits": snap.splits,
        "texel_world": snap.texel_world,
    })
}

fn gi_ui_json(world: &World) -> Value {
    let Some(snap) = world
        .get_resource::<RenderFeatureHost>()
        .and_then(gi_port::ui_snapshot)
    else {
        return Value::Null;
    };
    json!({
        "active_patches": snap.active_patches,
        "capacity": snap.capacity,
        "active_checked": snap.active_checked,
        "converged_patches": snap.converged_patches,
        "est_patches": snap.est_patches,
        "est_rays": snap.est_rays,
        "bounce_hits": snap.bounce_hits,
        "bounce_misses": snap.bounce_misses,
        "emissive_triangles": snap.emissive_triangles,
        "emissive_capacity": snap.emissive_capacity,
        "emissive_overflow": snap.emissive_overflow,
        "gate_frozen": snap.gate_frozen,
    })
}

fn collect_section(name: &str, world: &mut World) -> Value {
    match name {
        "pipeline" => pipeline_trace_json(world).unwrap_or(Value::Null),
        "settings" => render_settings_json(world),
        "shader_reload" => world
            .get_resource::<ShaderReloadState>()
            .map(shader_reload_state_json)
            .unwrap_or(Value::Null),
        "camera" => camera_snapshot_json(world).unwrap_or(Value::Null),
        "sun" => sun_snapshot_json(world).unwrap_or(Value::Null),
        "selection" => selection_snapshot_json(world),
        "monitor" => monitor_summary_json(world),
        "streaming" => streaming_snapshot_json(world).unwrap_or(Value::Null),
        "perf" => perf_brief_json(world),
        "cull" => cull_diag_json(world),
        "shadow" => shadow_ui_json(world),
        "gi" => gi_ui_json(world),
        "light_gizmo" => read_light_gizmo_snapshot(world)
            .map(|snap| {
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
                    "badges_drawn": snap.badges_drawn,
                    "directional_count": st.directional_count,
                    "point_count": st.point_count,
                    "spot_count": st.spot_count,
                    "emissive_total": st.emissive_total,
                    "emissive_shown": st.emissive_shown,
                    "line_segments": st.line_segments,
                })
            })
            .unwrap_or(Value::Null),
        "outline" => read_outline_snapshot(world)
            .map(|snap| {
                json!({
                    "enabled": snap.settings.enabled,
                    "width_px": snap.settings.width_px,
                    "color_srgb": snap.settings.color_srgb,
                    "occluded_alpha": snap.settings.occluded_alpha,
                    "active": snap.stats.active,
                    "drawn_primitives": snap.stats.drawn_primitives,
                    "mask_gpu_bytes": snap.stats.mask_gpu_bytes,
                })
            })
            .unwrap_or(Value::Null),
        "exposure" => read_exposure_snapshot(world)
            .map(|snap| exposure_json(&snap.settings, Some(snap.state)))
            .unwrap_or(Value::Null),
        "tod_grade" => read_tod_grade_snapshot(world)
            .map(|snap| tod_grade_snapshot_json(&snap, false))
            .unwrap_or(Value::Null),
        "auto_wb" => read_auto_wb_snapshot(world)
            .map(auto_wb_json)
            .unwrap_or(Value::Null),
        "axis_gizmo" => {
            let s = world
                .get_resource::<AxisGizmoSettings>()
                .copied()
                .unwrap_or_default();
            axis_gizmo_json(s)
        }
        "virtual_cursor" => {
            let s = world
                .get_resource::<VirtualCursorSettings>()
                .copied()
                .unwrap_or_default();
            let st = world
                .get_resource::<VirtualCursorState>()
                .cloned()
                .unwrap_or_default();
            virtual_cursor_json(&s, &st)
        }
        _ => Value::Null,
    }
}

/// `ash_renderer/editor_snapshot`：单次按需聚合快照与轻量版本心跳。
#[system]
pub(crate) fn editor_snapshot(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: EditorSnapshotParams = parse_params_or_default(params)?;
    if let Some(secs) = p.renew_diag_lease_secs
        && let Some(mut diag) = world.get_resource_mut::<CullDiagnostics>()
    {
        if secs.is_finite() && secs > 0.0 {
            diag.set_remote_lease(Some(secs));
        } else {
            diag.set_remote_lease(None);
        }
    }
    let versions = build_versions(world);
    let summary = build_summary(world);
    let mut sections_map = serde_json::Map::new();
    for name in p.sections {
        let key = name.trim().to_owned();
        if !key.is_empty() && !sections_map.contains_key(&key) {
            let val = collect_section(&key, world);
            sections_map.insert(key, val);
        }
    }
    Ok(json!({
        "versions": versions,
        "summary": summary,
        "sections": Value::Object(sections_map),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_and_requested_sections_are_serialized() {
        let mut world = World::new();
        let mut trace = FrameTrace::default();
        trace.begin_frame();
        world.insert_resource(trace);
        world.insert_resource(RenderMode::Unlit);
        world.insert_resource(SelectedEntity::default());
        world.insert_resource(SceneResetEpoch::default());

        let versions = build_versions(&world);
        assert_eq!(versions["frame_no"], 1);
        assert_eq!(versions["history_seq"], 0);
        let summary = build_summary(&world);
        assert_eq!(summary["render_mode"], "unlit");
        let pipe = collect_section("pipeline", &mut world);
        assert_eq!(pipe["frame_no"], 1);
        let vc = collect_section("virtual_cursor", &mut world);
        assert_eq!(vc["held"], json!([]));
        let unknown = collect_section("nonexistent", &mut world);
        assert!(unknown.is_null());
    }
}
