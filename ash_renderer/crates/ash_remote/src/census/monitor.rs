//! 持续监控与时间序列查询方法族：`monitor_stats`、`monitor_history` 与 `frame_sync`。
//! 通过 [`PerfLedger::latest`] O(1) 读取最近一帧墙钟耗时，避免全窗口克隆。

use bevy::{ecs::system::SystemParam, prelude::*};
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use ash_macros::system;

use ash_render_base::FrameSyncSettings;
use ash_render_core::{Context, EguiPassTiming, ImageCache, MeshPool, MonitorHistory, PerfLedger};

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

fn internal_memory_json(mesh_pool: Option<&MeshPool>, image_cache: Option<&ImageCache>) -> Value {
    let ((v_used, v_cap), (i_used, i_cap)) =
        mesh_pool.map(MeshPool::usage).unwrap_or(((0, 0), (0, 0)));
    let (img_cnt, img_bytes, img_grave) = image_cache.map_or((0, 0, 0), |c| {
        (c.resident_count(), c.resident_bytes(), c.graveyard_len())
    });
    json!({
        "mesh_vertex_used": v_used,
        "mesh_vertex_capacity": v_cap,
        "mesh_index_used": i_used,
        "mesh_index_capacity": i_cap,
        "image_resident_count": img_cnt,
        "image_resident_bytes": img_bytes,
        "image_graveyard": img_grave,
    })
}

fn device_local_vram(ctx: Option<&Context>) -> Option<(u64, u64)> {
    ctx.and_then(Context::memory_budget).map(|heaps| {
        heaps
            .iter()
            .filter(|h| h.device_local)
            .fold((0u64, 0u64), |(u, b), h| (u + h.usage, b + h.budget))
    })
}

fn build_monitor_summary_json(
    history: Option<&MonitorHistory>,
    ctx: Option<&Context>,
    mesh_pool: Option<&MeshPool>,
    image_cache: Option<&ImageCache>,
    perf: Option<&PerfLedger>,
    egui_timing: Option<&EguiPassTiming>,
    frame_sync: Option<&FrameSyncSettings>,
) -> Value {
    let last = history.and_then(|h| h.samples().back().copied());
    let frame_wall = perf.and_then(|p| p.latest()).map(|s| s.frame_wall_ms);
    let vram = device_local_vram(ctx);
    json!({
        "fps": last.map(|s| s.fps),
        "frame_wall_ms": frame_wall,
        "egui_pass_ms": egui_timing.map(|e| e.last_ms),
        "egui_pass_p50_ms": egui_timing.and_then(|e| e.p50()),
        "egui_pass_samples": egui_timing.map_or(0, |e| e.sample_count()),
        "ms": last.map(|s| s.ms),
        "elapsed_secs": last.map(|s| s.elapsed),
        "history_len": history.map_or(0, |h| h.samples().len()),
        "history_seq": history.map_or(0, MonitorHistory::sample_seq),
        "refresh_millihertz": frame_sync.and_then(|f| f.refresh_millihertz),
        "frame_sync_enabled": frame_sync.is_some_and(|f| f.enabled),
        "proc_working_set": last.and_then(|s| s.proc_working_set),
        "sys_total": last.and_then(|s| s.sys).map(|(t, _)| t),
        "sys_avail": last.and_then(|s| s.sys).map(|(_, a)| a),
        "vram_device_local": vram.map(|(u, b)| json!({"usage": u, "budget": b})),
        "internal": internal_memory_json(mesh_pool, image_cache),
    })
}

/// `ash_renderer/monitor_stats`：持续监控快照（只读）。
#[system]
pub(crate) fn monitor_stats(In(_params): In<Option<Value>>, src: MonitorSources) -> BrpResult {
    Ok(build_monitor_summary_json(
        Some(&src.history),
        src.ctx.as_deref(),
        Some(&src.mesh_pool),
        Some(&src.image_cache),
        Some(&src.perf),
        Some(&src.egui_timing),
        Some(&src.frame_sync),
    ))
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
    build_monitor_summary_json(
        world.get_resource::<MonitorHistory>(),
        world.get_resource::<Context>(),
        world.get_resource::<MeshPool>(),
        world.get_resource::<ImageCache>(),
        world.get_resource::<PerfLedger>(),
        world.get_resource::<EguiPassTiming>(),
        world.get_resource::<FrameSyncSettings>(),
    )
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

    // 先筛选采样点引用并按尾部上限截断，再序列化 JSON，避免长窗口多点堆分配浪费。
    let matched_refs: Vec<_> = src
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
        .collect();
    let truncated = matched_refs.len() > max_points;
    let start = matched_refs.len().saturating_sub(max_points);
    let samples: Vec<Value> = matched_refs[start..]
        .iter()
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

    Ok(json!({
        "history_len": src.history.samples().len(),
        "history_seq": src.history.sample_seq(),
        "latest_elapsed": latest_elapsed,
        "truncated": truncated,
        "samples": samples,
        "internal": internal_memory_json(Some(&src.mesh_pool), Some(&src.image_cache)),
    }))
}
