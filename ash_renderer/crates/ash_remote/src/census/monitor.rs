//! 持续监控读数方法族：`monitor_stats` 与 `frame_sync`。
//! `monitor_stats` 通过 [`PerfLedger::latest`] O(1) 读取最近一帧墙钟耗时，避免全窗口克隆。

use bevy::{ecs::system::SystemParam, prelude::*};
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use ash_macros::system;

use ash_render_core::{Context, EguiPassTiming, ImageCache, MeshPool, MonitorHistory, PerfLedger};
use ash_render_skeleton::FrameSyncSettings;

use crate::common::params::parse_params_or_default;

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
    let last = src.history.samples.back().copied();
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
        "history_len": src.history.samples.len(),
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
