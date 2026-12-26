//! 持续监控读数方法族：`monitor_stats` 与 `frame_sync`。
//! `monitor_stats` 通过 [`PerfLedger::latest`] O(1) 读取最近一帧墙钟耗时，避免全窗口克隆。

use bevy::{ecs::system::SystemParam, prelude::*};
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use ash_macros::system;

use ash_render_core::{Context, EguiPassTiming, ImageCache, MeshPool, MonitorHistory, PerfLedger};
use ash_render_base::FrameSyncSettings;

use crate::common::params::{invalid_params, parse_params_or_default};

#[derive(SystemParam)]
pub(crate) struct MonitorSources<'w> {
    history: Res<'w, MonitorHistory>,
    ctx: Option<Res<'w, Context>>,
    mesh_pool: Res<'w, MeshPool>,
    image_cache: Res<'w, ImageCache>,
    perf: Res<'w, PerfLedger>,
    egui_timing: Res<'w, EguiPassTiming>,
    frame_sync: Res<'w, FrameSyncSettings>,
}

/// `ash_renderer/monitor_stats`：持续监控快照（只读）。
#[system]
pub(crate) fn monitor_stats(In(_params): In<Option<Value>>, src: MonitorSources) -> BrpResult {
    let last = src.history.samples().back().copied();
    let frame_wall = src.perf.latest().map(|s| s.frame_wall_ms);
    let vram = src
        .ctx
        .as_deref()
        .and_then(Context::memory_budget)
        .map(|heaps| {
            heaps
                .iter()
                .filter(|h| h.device_local)
                .fold((0u64, 0u64), |(u, b), h| (u + h.usage, b + h.budget))
        });
    let ((v_used, v_cap), (i_used, i_cap)) = src.mesh_pool.usage();
    Ok(json!({
        "fps": last.map(|s| s.fps),
        "frame_wall_ms": frame_wall,
        "egui_pass_ms": src.egui_timing.last_ms,
        "egui_pass_p50_ms": src.egui_timing.p50(),
        "egui_pass_samples": src.egui_timing.sample_count(),
        "ms": last.map(|s| s.ms),
        "elapsed_secs": last.map(|s| s.elapsed),
        "history_len": src.history.samples().len(),
        "refresh_millihertz": src.frame_sync.refresh_millihertz,
        "frame_sync_enabled": src.frame_sync.enabled,
        "proc_working_set": last.and_then(|s| s.proc_working_set),
        "sys_total": last.and_then(|s| s.sys).map(|(t, _)| t),
        "sys_avail": last.and_then(|s| s.sys).map(|(_, a)| a),
        "vram_device_local": vram.map(|(u, b)| json!({"usage": u, "budget": b})),
        "internal": {
            "mesh_vertex_used": v_used,
            "mesh_vertex_capacity": v_cap,
            "mesh_index_used": i_used,
            "mesh_index_capacity": i_cap,
            "image_resident_count": src.image_cache.resident_count(),
            "image_resident_bytes": src.image_cache.resident_bytes(),
            "image_graveyard": src.image_cache.graveyard_len(),
        },
    }))
}

#[derive(serde::Deserialize, Default)]
struct FrameSyncParams {
    #[serde(default)]
    enabled: Option<bool>,
}

/// `ash_renderer/frame_sync`：帧率同步开关读写。
#[system]
pub(crate) fn frame_sync_cmd(
    In(params): In<Option<Value>>,
    mut settings: ResMut<FrameSyncSettings>,
) -> BrpResult {
    let p: FrameSyncParams = parse_params_or_default(params)?;
    if let Some(enabled) = p.enabled {
        settings.enabled = enabled;
    }
    Ok(json!({
        "enabled": settings.enabled,
        "refresh_millihertz": settings.refresh_millihertz,
    }))
}

/// 供 `editor_snapshot` 复用的监控摘要快照（只读，零拷贝全历史）。
pub(crate) fn monitor_summary_json(world: &World) -> Value {
    let history = world.get_resource::<MonitorHistory>();
    let last = history.and_then(|h| h.samples().back().copied());
    let frame_wall = world
        .get_resource::<PerfLedger>()
        .and_then(|p| p.latest())
        .map(|s| s.frame_wall_ms);
    let egui_timing = world.get_resource::<EguiPassTiming>();
    let frame_sync = world.get_resource::<FrameSyncSettings>();
    let vram = world
        .get_resource::<Context>()
        .and_then(Context::memory_budget)
        .map(|heaps| {
            heaps
                .iter()
                .filter(|h| h.device_local)
                .fold((0u64, 0u64), |(u, b), h| (u + h.usage, b + h.budget))
        });
    let ((v_used, v_cap), (i_used, i_cap)) = world
        .get_resource::<MeshPool>()
        .map(MeshPool::usage)
        .unwrap_or(((0, 0), (0, 0)));
    let (img_cnt, img_bytes, img_grave) = world.get_resource::<ImageCache>().map_or((0, 0, 0), |c| {
        (c.resident_count(), c.resident_bytes(), c.graveyard_len())
    });
    json!({
        "fps": last.map(|s| s.fps),
        "frame_wall_ms": frame_wall,
        "egui_pass_ms": egui_timing.map(|e| e.last_ms),
        "egui_pass_p50_ms": egui_timing.and_then(|e| e.p50()),
        "egui_pass_samples": egui_timing.map_or(0, |e| e.sample_count()),
        "ms": last.map(|s| s.ms),
        "elapsed_secs": last.map(|s| s.elapsed),
        "history_len": history.map_or(0, |h| h.samples().len()),
        "refresh_millihertz": frame_sync.and_then(|f| f.refresh_millihertz),
        "frame_sync_enabled": frame_sync.is_some_and(|f| f.enabled),
        "proc_working_set": last.and_then(|s| s.proc_working_set),
        "sys_total": last.and_then(|s| s.sys).map(|(t, _)| t),
        "sys_avail": last.and_then(|s| s.sys).map(|(_, a)| a),
        "vram_device_local": vram.map(|(u, b)| json!({"usage": u, "budget": b})),
        "internal": {
            "mesh_vertex_used": v_used,
            "mesh_vertex_capacity": v_cap,
            "mesh_index_used": i_used,
            "mesh_index_capacity": i_cap,
            "image_resident_count": img_cnt,
            "image_resident_bytes": img_bytes,
            "image_graveyard": img_grave,
        },
    })
}

#[derive(serde::Deserialize, Default)]
struct MonitorHistoryParams {
    /// 增量游标：仅返回 `elapsed > since_elapsed` 的新采样点。
    #[serde(default)]
    since_elapsed: Option<f32>,
    /// 时间窗口（秒，默认 600 秒）；仅在未提供 `since_elapsed` 时生效。
    #[serde(default)]
    span_secs: Option<f32>,
    /// 单次最多返回点数（默认 2400，约 20 分钟 @ 0.5s）。
    #[serde(default)]
    max_points: Option<usize>,
}

/// `ash_renderer/monitor_history`：按时间窗或增量游标返回 `MonitorHistory` 时间序列（只读）。
#[system]
pub(crate) fn monitor_history(In(params): In<Option<Value>>, src: MonitorSources) -> BrpResult {
    let p: MonitorHistoryParams = parse_params_or_default(params)?;
    if p.since_elapsed.is_some_and(|v| !v.is_finite() || v < 0.0) {
        return Err(invalid_params("since_elapsed 必须是非负有限秒数"));
    }
    if p.span_secs.is_some_and(|v| !v.is_finite() || v <= 0.0) {
        return Err(invalid_params("span_secs 必须是正有限秒数"));
    }
    let max_points = p.max_points.unwrap_or(2400).clamp(1, 7200);
    let latest_elapsed = src.history.samples().back().map(|s| s.elapsed);
    let min_elapsed = if let Some(since) = p.since_elapsed {
        since
    } else {
        let span = p.span_secs.unwrap_or(600.0);
        latest_elapsed.map_or(0.0, |t| (t - span).max(0.0))
    };

    let mut matched: Vec<Value> = src
        .history
        .samples()
        .iter()
        .filter(|s| {
            if p.since_elapsed.is_some() {
                s.elapsed > min_elapsed
            } else {
                s.elapsed >= min_elapsed
            }
        })
        .map(|s| {
            json!({
                "elapsed": s.elapsed,
                "fps": s.fps,
                "ms": s.ms,
                "proc_working_set": s.proc_working_set,
                "sys_total": s.sys.map(|(t, _)| t),
                "sys_avail": s.sys.map(|(_, a)| a),
                "vram_usage": s.vram.map(|(u, _)| u),
                "vram_budget": s.vram.map(|(_, b)| b),
            })
        })
        .collect();
    let truncated = matched.len() > max_points;
    if truncated {
        let drop_n = matched.len() - max_points;
        matched.drain(0..drop_n);
    }

    let ((v_used, v_cap), (i_used, i_cap)) = src.mesh_pool.usage();
    Ok(json!({
        "history_len": src.history.samples().len(),
        "latest_elapsed": latest_elapsed,
        "truncated": truncated,
        "samples": matched,
        "internal": {
            "mesh_vertex_used": v_used,
            "mesh_vertex_capacity": v_cap,
            "mesh_index_used": i_used,
            "mesh_index_capacity": i_cap,
            "image_resident_count": src.image_cache.resident_count(),
            "image_resident_bytes": src.image_cache.resident_bytes(),
            "image_graveyard": src.image_cache.graveyard_len(),
        },
    }))
}
