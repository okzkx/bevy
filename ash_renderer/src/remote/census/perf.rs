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

/// `ash_renderer/perf_stats`：帧时间分位数 + CPU 分段均值 + 显存/规模读数
///（只读）。分位数按 PerfLedger 当前环形窗口（最近 [`PERF_WINDOW`] 帧）现算。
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
    Ok(json!({
        "cpu_total_ms": percentile_block(&perf, |s| s.cpu_total_ms),
        "frame_wall_ms": percentile_block(&perf, |s| s.frame_wall_ms),
        "gpu_total_ms": percentile_block(&perf, |s| s.gpu_total_ms),
        "gpu_lighting_ms": percentile_block(&perf, |s| s.gpu_lighting_ms),
        "gpu_gbuffer_ms": percentile_block(&perf, |s| s.gpu_gbuffer_ms),
        "gpu_shadow_ms": percentile_block(&perf, |s| s.gpu_shadow_ms),
        "gpu_shadow_build_ms": percentile_block(&perf, |s| s.gpu_shadow_build_ms),
        "gpu_shadow_c0_ms": percentile_block(&perf, |s| s.gpu_shadow_c0_ms),
        "gpu_shadow_c1_ms": percentile_block(&perf, |s| s.gpu_shadow_c1_ms),
        "gpu_shadow_c2_ms": percentile_block(&perf, |s| s.gpu_shadow_c2_ms),
        "gpu_shadow_c3_ms": percentile_block(&perf, |s| s.gpu_shadow_c3_ms),
        "gpu_shadow_eval_ms": percentile_block(&perf, |s| s.gpu_shadow_eval_ms),
        "gpu_compute_ms": percentile_block(&perf, |s| s.gpu_compute_ms),
        "gpu_hiz_ms": percentile_block(&perf, |s| s.gpu_hiz_ms),
        "gpu_ibl_capture_ms": percentile_block(&perf, |s| s.gpu_ibl_capture_ms),
        "gpu_ray_tracing_tlas_ms": percentile_block(&perf, |s| s.gpu_ray_tracing_tlas_ms),
        "gpu_ray_tracing_rays_ms": percentile_block(&perf, |s| s.gpu_ray_tracing_rays_ms),
        "gpu_gi_ms": percentile_block(&perf, |s| s.gpu_gi_ms),
        "gpu_gi_world_prep_ms": percentile_block(&perf, |s| s.gpu_gi_world_prep_ms),
        "gpu_gi_estimate_ms": percentile_block(&perf, |s| s.gpu_gi_estimate_ms),
        "gpu_gi_world_filter_ms": percentile_block(&perf, |s| s.gpu_gi_world_filter_ms),
        "gpu_gi_screen_ms": percentile_block(&perf, |s| s.gpu_gi_screen_ms),
        "gpu_gi_tlas_ms": percentile_block(&perf, |s| s.gpu_gi_tlas_ms),
        "gpu_ssao_ms": percentile_block(&perf, |s| s.gpu_ssao_ms),
        "gpu_ssr_ms": percentile_block(&perf, |s| s.gpu_ssr_ms),
        "gpu_present_ms": percentile_block(&perf, |s| s.gpu_present_ms),
        "sections_mean": {
            "wait_slot_ms": mean_of(&perf, |s| s.wait_slot_ms),
            "acquire_ms": mean_of(&perf, |s| s.acquire_ms),
            "assemble_ms": mean_of(&perf, |s| s.assemble_ms),
            "rings_ms": mean_of(&perf, |s| s.rings_ms),
            "rings_shadow_ms": mean_of(&perf, |s| s.rings_shadow_ms),
            "rings_cluster_ms": mean_of(&perf, |s| s.rings_cluster_ms),
            "rings_prepare_gi_ms": mean_of(&perf, |s| s.rings_prepare_gi_ms),
            "rings_tables_ms": mean_of(&perf, |s| s.rings_tables_ms),
            "record_submit_ms": mean_of(&perf, |s| s.record_submit_ms),
            "present_ms": mean_of(&perf, |s| s.present_ms),
        },
        "latest": last.map(|s| json!({
            "frame_wall_ms": s.frame_wall_ms,
            "cpu_total_ms": s.cpu_total_ms,
            "gpu_total_ms": s.gpu_total_ms,
            "instance_rows": s.instance_rows,
            "visible_rows": s.visible_rows,
        })),
        "scale": {
            "instance_rows": last.as_ref().map(|s| s.instance_rows),
            "visible_rows": last.as_ref().map(|s| s.visible_rows),
            "ledger_rows": ledger.len(),
            "object_slots": ledger.stats.object_slots,
            "material_slots": ledger.stats.material_slots,
            "scan_candidates": ledger.stats.scan_candidates,
        },
        "memory": {
            "mesh_vertex_used": v_used,
            "mesh_vertex_capacity": v_cap,
            "mesh_index_used": i_used,
            "mesh_index_capacity": i_cap,
            "image_resident_count": image_cache.resident_count(),
            "image_resident_bytes": image_cache.resident_bytes(),
            "image_graveyard": image_cache.graveyard_len(),
            "upload_bytes_total": ledger.stats.upload_bytes_total,
        },
        "workload": { "enabled": workload.enabled, "rows": workload.rows },
        "gpu_timer_enabled": timer.enabled,
        "staleness_note": "分位数 = PerfLedger 环形窗口现算（Last 帧循环逐帧 push）；GPU 区间 = 本槽两帧前的提交",
    }))
}

/// `ash_renderer/perf_samples`：原始样本导出（`{"last": N}` 取最近 N 条，
/// 缺省 256，上限 2048 = 窗口容量）——报告期离线汇总（CSV/表格）的数据源。
///
/// # Errors
/// 参数不合法（last 非法值）。
#[system]
pub(crate) fn perf_samples(In(params): In<Option<Value>>, perf: Res<PerfLedger>) -> BrpResult {
    let p: LastParams = parse_params_or_default(params)?;
    let last = p.last.unwrap_or(256); // 缺省导出条数
    if last > PERF_WINDOW {
        return Err(invalid_params("last 上限 2048（窗口容量）"));
    }
    let all = perf.snapshot();
    let start = all.len().saturating_sub(last);
    let rows: Vec<Value> = all
        .iter()
        .skip(start)
        .map(|s| {
            json!({
                "frame_wall_ms": s.frame_wall_ms,
                "cpu_total_ms": s.cpu_total_ms,
                "wait_slot_ms": s.wait_slot_ms,
                "acquire_ms": s.acquire_ms,
                "assemble_ms": s.assemble_ms,
                "rings_ms": s.rings_ms,
                "rings_shadow_ms": s.rings_shadow_ms,
                "rings_cluster_ms": s.rings_cluster_ms,
                "rings_prepare_gi_ms": s.rings_prepare_gi_ms,
                "rings_tables_ms": s.rings_tables_ms,
                "record_submit_ms": s.record_submit_ms,
                "present_ms": s.present_ms,
                "gpu_compute_ms": s.gpu_compute_ms,
                "gpu_shadow_ms": s.gpu_shadow_ms,
                "gpu_shadow_build_ms": s.gpu_shadow_build_ms,
                "gpu_shadow_c0_ms": s.gpu_shadow_c0_ms,
                "gpu_shadow_c1_ms": s.gpu_shadow_c1_ms,
                "gpu_shadow_c2_ms": s.gpu_shadow_c2_ms,
                "gpu_shadow_c3_ms": s.gpu_shadow_c3_ms,
                "gpu_shadow_eval_ms": s.gpu_shadow_eval_ms,
                "gpu_gbuffer_ms": s.gpu_gbuffer_ms,
                "gpu_lighting_ms": s.gpu_lighting_ms,
                "gpu_hiz_ms": s.gpu_hiz_ms,
                "gpu_gi_ms": s.gpu_gi_ms,
                "gpu_gi_world_prep_ms": s.gpu_gi_world_prep_ms,
                "gpu_gi_estimate_ms": s.gpu_gi_estimate_ms,
                "gpu_gi_world_filter_ms": s.gpu_gi_world_filter_ms,
                "gpu_gi_screen_ms": s.gpu_gi_screen_ms,
                "gpu_gi_tlas_ms": s.gpu_gi_tlas_ms,
                "gpu_ssao_ms": s.gpu_ssao_ms,
                "gpu_ssr_ms": s.gpu_ssr_ms,
                "gpu_ibl_capture_ms": s.gpu_ibl_capture_ms,
                "gpu_ray_tracing_tlas_ms": s.gpu_ray_tracing_tlas_ms,
                "gpu_ray_tracing_rays_ms": s.gpu_ray_tracing_rays_ms,
                "gpu_present_ms": s.gpu_present_ms,
                "gpu_total_ms": s.gpu_total_ms,
                "instance_rows": s.instance_rows,
                "visible_rows": s.visible_rows,
            })
        })
        .collect();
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
