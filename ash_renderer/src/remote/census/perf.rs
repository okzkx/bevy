//! 性能读数与变更形态方法族：`perf_stats`（分位数 + 分段均值 + 显存/
//! 规模读数）、`perf_samples`（原始样本导出，离线汇总用）、`workload`（变更
//! 形态开关写方法）——压测矩阵的采集与注入通道。
//!
//! 边界：只读账面/只写工作负载开关，读数不回灌绘制决策。perf 读数 = PerfLedger
//! 环形窗口快照（Last 帧循环逐帧 push，handler 在 RemoteLast 读）。

use bevy::{prelude::*, remote::BrpResult};
use serde_json::{json, Value};

use ash_macros::system;

use crate::{
    render::{FrameSample, GpuTimer, ImageCache, MeshPool, PerfLedger},
    scene::{InstanceLedger, WorkloadSettings},
};

use crate::remote::common::params::{
    invalid_params, parse_params, parse_params_or_default, res_mut,
};

/// PerfLedger 环形窗口容量（= render 内 `PerfLedger::CAPACITY`，未导出）。
const PERF_WINDOW: usize = 2048;

/// 窗口内字段均值（空窗口 = 0）与样本数。
fn mean_and_len(ledger: &PerfLedger, field: impl Fn(&FrameSample) -> f32) -> (f32, usize) {
    let values: Vec<f32> = ledger.snapshot().iter().map(field).collect();
    let mean = if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f32>() / values.len() as f32
    };
    (mean, values.len())
}

/// 分位数三元组（p50/p95/p99）+ 均值，从 PerfLedger 现算（保留三位小数）。
fn percentile_block(ledger: &PerfLedger, field: impl Fn(&FrameSample) -> f32) -> Value {
    let pick = |p: f32| {
        ledger
            .percentile(p, &field)
            .map(|v| (v * 1000.0).round() / 1000.0)
    };
    let (mean, n) = mean_and_len(ledger, &field);
    json!({
        "p50": pick(0.50),
        "p95": pick(0.95),
        "p99": pick(0.99),
        "mean": (mean * 1000.0).round() / 1000.0,
        "n": n,
    })
}

/// 字段均值（三位小数；空窗口返回 0）。
fn mean_of(ledger: &PerfLedger, field: impl Fn(&FrameSample) -> f32) -> f64 {
    let (mean, _) = mean_and_len(ledger, field);
    (mean * 1000.0).round() as f64 / 1000.0
}

/// `ash_renderer/perf_stats`：帧时间分位数 + CPU 分段均值（含 F32 细分与旧键 `rings_shadow_ms`）+
/// 非重叠 GPU 分段 + 显存/规模读数（只读）。
///
/// # Errors
/// 诊断资源缺席（系统参数校验失败，bevy_remote 回 internal）。
#[system]
pub(crate) fn perf_stats(
    In(_params): In<Option<Value>>,
    perf: Res<PerfLedger>,
    timer: Res<GpuTimer>,
    ledger: Res<InstanceLedger>,
    pool: Res<MeshPool>,
    image_cache: Res<ImageCache>,
    workload: Res<WorkloadSettings>,
) -> BrpResult {
    let ((v_used, v_cap), (i_used, i_cap)) = pool.usage();
    let last = perf.snapshot().pop();
    let sections_mean = json!({
        "wait_slot_ms": mean_of(&perf, |s| s.wait_slot_ms),
        "acquire_ms": mean_of(&perf, |s| s.acquire_ms),
        "assemble_ms": mean_of(&perf, |s| s.assemble_ms),
        "rings_ms": mean_of(&perf, |s| s.rings_ms),
        "rings_scene_prep_ms": mean_of(&perf, |s| s.rings_scene_prep_ms),
        "rings_dirty_log_ms": mean_of(&perf, |s| s.rings_dirty_log_ms),
        "rings_view_light_ms": mean_of(&perf, |s| s.rings_view_light_ms),
        "rings_ibl_ms": mean_of(&perf, |s| s.rings_ibl_ms),
        "rings_aabb_ms": mean_of(&perf, |s| s.rings_aabb_ms),
        "rings_shadow_ubo_ms": mean_of(&perf, |s| s.rings_shadow_ubo_ms),
        "rings_shadow_ms": mean_of(&perf, |s| s.rings_shadow_ms),
        "rings_cluster_ms": mean_of(&perf, |s| s.rings_cluster_ms),
        "rings_prepare_gi_ms": mean_of(&perf, |s| s.rings_prepare_gi_ms),
        "rings_tables_ms": mean_of(&perf, |s| s.rings_tables_ms),
        "record_submit_ms": mean_of(&perf, |s| s.record_submit_ms),
        "present_ms": mean_of(&perf, |s| s.present_ms),
    });
    let memory = json!({
        "mesh_vertex_used": v_used,
        "mesh_vertex_capacity": v_cap,
        "mesh_index_used": i_used,
        "mesh_index_capacity": i_cap,
        "image_resident_count": image_cache.resident_count(),
        "image_resident_bytes": image_cache.resident_bytes(),
        "image_graveyard": image_cache.graveyard_len(),
        "upload_bytes_total": ledger.stats.upload_bytes_total,
    });
    let mut out = serde_json::Map::new();
    let mut insert_pct = |key: &str, f: fn(&FrameSample) -> f32| {
        out.insert(key.to_string(), percentile_block(&perf, f));
    };
    insert_pct("cpu_total_ms", |s| s.cpu_total_ms);
    insert_pct("frame_wall_ms", |s| s.frame_wall_ms);
    insert_pct("gpu_total_ms", |s| s.gpu_total_ms);
    insert_pct("gpu_composite_ms", |s| s.gpu_composite_ms);
    insert_pct("gpu_transparent_ms", |s| s.gpu_transparent_ms);
    insert_pct("gpu_lighting_ms", |s| s.gpu_lighting_ms);
    insert_pct("gpu_gbuffer_ms", |s| s.gpu_gbuffer_ms);
    insert_pct("gpu_shadow_ms", |s| s.gpu_shadow_ms);
    insert_pct("gpu_shadow_build_ms", |s| s.gpu_shadow_build_ms);
    insert_pct("gpu_shadow_c0_ms", |s| s.gpu_shadow_c0_ms);
    insert_pct("gpu_shadow_c1_ms", |s| s.gpu_shadow_c1_ms);
    insert_pct("gpu_shadow_c2_ms", |s| s.gpu_shadow_c2_ms);
    insert_pct("gpu_shadow_c3_ms", |s| s.gpu_shadow_c3_ms);
    insert_pct("gpu_shadow_eval_ms", |s| s.gpu_shadow_eval_ms);
    insert_pct("gpu_compute_ms", |s| s.gpu_compute_ms);
    insert_pct("gpu_hiz_ms", |s| s.gpu_hiz_ms);
    insert_pct("gpu_ibl_capture_ms", |s| s.gpu_ibl_capture_ms);
    insert_pct("gpu_ray_tracing_tlas_ms", |s| s.gpu_ray_tracing_tlas_ms);
    insert_pct("gpu_ray_tracing_rays_ms", |s| s.gpu_ray_tracing_rays_ms);
    insert_pct("gpu_gi_ms", |s| s.gpu_gi_ms);
    insert_pct("gpu_gi_world_prep_ms", |s| s.gpu_gi_world_prep_ms);
    insert_pct("gpu_gi_estimate_ms", |s| s.gpu_gi_estimate_ms);
    insert_pct("gpu_gi_world_filter_ms", |s| s.gpu_gi_world_filter_ms);
    insert_pct("gpu_gi_screen_ms", |s| s.gpu_gi_screen_ms);
    insert_pct("gpu_gi_tlas_ms", |s| s.gpu_gi_tlas_ms);
    insert_pct("gpu_ssao_ms", |s| s.gpu_ssao_ms);
    insert_pct("gpu_ssr_ms", |s| s.gpu_ssr_ms);
    insert_pct("gpu_present_ms", |s| s.gpu_present_ms);
    out.insert("sections_mean".to_string(), sections_mean);
    out.insert(
        "latest".to_string(),
        json!(last.map(|s| json!({
            "frame_wall_ms": s.frame_wall_ms,
            "cpu_total_ms": s.cpu_total_ms,
            "gpu_total_ms": s.gpu_total_ms,
            "instance_rows": s.instance_rows,
            "visible_rows": s.visible_rows,
        }))),
    );
    out.insert(
        "scale".to_string(),
        json!({
            "instance_rows": last.as_ref().map(|s| s.instance_rows),
            "visible_rows": last.as_ref().map(|s| s.visible_rows),
            "ledger_rows": ledger.len(),
            "object_slots": ledger.stats.object_slots,
            "material_slots": ledger.stats.material_slots,
            "scan_candidates": ledger.stats.scan_candidates,
        }),
    );
    out.insert("memory".to_string(), memory);
    out.insert(
        "workload".to_string(),
        json!({ "enabled": workload.enabled, "rows": workload.rows }),
    );
    out.insert("gpu_timer_enabled".to_string(), json!(timer.enabled));
    out.insert(
        "staleness_note".to_string(),
        json!("分位数 = PerfLedger 环形窗口现算（Last 帧循环逐帧 push）；GPU 区间 = 本槽两帧前的提交"),
    );
    Ok(Value::Object(out))
}

/// `ash_renderer/perf_samples`：原始样本导出（`{"last": N}` 取最近 N 条，
/// 缺省 256，上限 2048 = 窗口容量）——报告期离线汇总（CSV/表格）的数据源。
///
/// # Errors
/// 参数不合法（`last` 超出上限）或序列化失败。
#[system]
pub(crate) fn perf_samples(In(params): In<Option<Value>>, perf: Res<PerfLedger>) -> BrpResult {
    let p: LastParams = parse_params_or_default(params)?;
    let last = p.last.unwrap_or(256); // 缺省导出条数
    if last > PERF_WINDOW {
        return Err(invalid_params("last 上限 2048（窗口容量）"));
    }
    let all = perf.snapshot();
    let start = all.len().saturating_sub(last);
    let mut rows = Vec::with_capacity(all.len().saturating_sub(start));
    for sample in all.iter().skip(start) {
        rows.push(
            serde_json::to_value(sample)
                .map_err(|e| invalid_params(format!("帧样本序列化失败：{e}")))?,
        );
    }
    Ok(json!({ "total": all.len(), "returned": rows.len(), "samples": rows }))
}

/// `ash_renderer/workload`：变更形态开关写（压测矩阵的少量变化/全动态注入）。
/// `rows = 0` 或 `enabled = false` = 零变化。返回写后读回（对账用）。
///
/// # Errors
/// 参数缺失/不合法。
#[system]
pub(crate) fn workload(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    #[derive(serde::Deserialize)]
    struct WorkloadParams {
        enabled: bool,
        #[serde(default)]
        rows: Option<usize>,
    }
    let p: WorkloadParams = parse_params(params, "params 缺失：需要 enabled 与可选 rows")?;
    let mut settings = res_mut::<WorkloadSettings>(world)?;
    settings.enabled = p.enabled;
    if let Some(rows) = p.rows {
        settings.rows = rows;
    }
    let readback = *settings;
    Ok(json!({ "workload": { "enabled": readback.enabled, "rows": readback.rows } }))
}

#[derive(serde::Deserialize, Default)]
struct LastParams {
    #[serde(default)]
    last: Option<usize>,
}
