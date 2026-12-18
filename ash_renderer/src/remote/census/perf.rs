//! 性能读数与变更形态方法族：`perf_stats`（单次快照 + 复用 scratch 一次排序求全部分位数与均值）、
//! `perf_samples`（原始样本导出）、`workload`（变更形态开关）。

use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use ash_macros::system;

use crate::{
    render::{FrameSample, GpuTimer, ImageCache, MeshPool, PerfLedger},
    scene::{InstanceLedger, WorkloadSettings},
};

use crate::remote::common::params::{
    invalid_params, parse_params, parse_params_or_default, res_mut,
};

fn round_ms(v: f32) -> f32 {
    (v * 1000.0).round() / 1000.0
}

/// 在单次快照切片上复用 `scratch` 计算分位数三元组与均值（保留三位小数）。
fn percentile_block(
    samples: &[FrameSample],
    scratch: &mut Vec<f32>,
    field: fn(&FrameSample) -> f32,
) -> Value {
    let s = PerfLedger::summarize_slice(samples, scratch, field);
    json!({
        "p50": s.p50.map(round_ms),
        "p95": s.p95.map(round_ms),
        "p99": s.p99.map(round_ms),
        "mean": round_ms(s.mean),
        "n": s.n,
    })
}

/// `ash_renderer/perf_stats`：帧时间分位数 + CPU 分段均值（含 F32 五子段与兼容别名 `rings_shadow_ms`）+
/// 非重叠 GPU 分段 + 显存/规模读数（只读）。单次调用仅拍 1 份快照并复用 1 块 scratch 排序。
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
    let samples = perf.snapshot();
    let mut scratch = Vec::with_capacity(samples.len());
    let last = samples.last();

    let mean = |f: fn(&FrameSample) -> f32| PerfLedger::mean_slice_rounded(&samples, f);
    let sections_mean = json!({
        "wait_slot_ms": mean(|s| s.wait_slot_ms),
        "acquire_ms": mean(|s| s.acquire_ms),
        "assemble_ms": mean(|s| s.assemble_ms),
        "rings_ms": mean(|s| s.rings_ms),
        "rings_scene_prep_ms": mean(|s| s.rings_scene_prep_ms),
        "rings_dirty_log_ms": mean(|s| s.rings_dirty_log_ms),
        "rings_view_light_ms": mean(|s| s.rings_view_light_ms),
        "rings_ibl_ms": mean(|s| s.rings_ibl_ms),
        "rings_aabb_ms": mean(|s| s.rings_aabb_ms),
        "rings_shadow_ubo_ms": mean(|s| s.rings_shadow_ubo_ms),
        "rings_shadow_ms": mean(|s| s.rings_shadow_ms),
        "rings_cluster_ms": mean(|s| s.rings_cluster_ms),
        "rings_prepare_gi_ms": mean(|s| s.rings_prepare_gi_ms),
        "rings_tables_ms": mean(|s| s.rings_tables_ms),
        "record_submit_ms": mean(|s| s.record_submit_ms),
        "present_ms": mean(|s| s.present_ms),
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
    type MetricExtractor = (&'static str, fn(&FrameSample) -> f32);
    let metrics: &[MetricExtractor] = &[
        ("cpu_total_ms", |s| s.cpu_total_ms),
        ("frame_wall_ms", |s| s.frame_wall_ms),
        ("gpu_total_ms", |s| s.gpu_total_ms),
        ("gpu_composite_ms", |s| s.gpu_composite_ms),
        ("gpu_transparent_ms", |s| s.gpu_transparent_ms),
        ("gpu_lighting_ms", |s| s.gpu_lighting_ms),
        ("gpu_gbuffer_ms", |s| s.gpu_gbuffer_ms),
        ("gpu_shadow_ms", |s| s.gpu_shadow_ms),
        ("gpu_shadow_build_ms", |s| s.gpu_shadow_build_ms),
        ("gpu_shadow_c0_ms", |s| s.gpu_shadow_c0_ms),
        ("gpu_shadow_c1_ms", |s| s.gpu_shadow_c1_ms),
        ("gpu_shadow_c2_ms", |s| s.gpu_shadow_c2_ms),
        ("gpu_shadow_c3_ms", |s| s.gpu_shadow_c3_ms),
        ("gpu_shadow_eval_ms", |s| s.gpu_shadow_eval_ms),
        ("gpu_compute_ms", |s| s.gpu_compute_ms),
        ("gpu_hiz_ms", |s| s.gpu_hiz_ms),
        ("gpu_ibl_capture_ms", |s| s.gpu_ibl_capture_ms),
        ("gpu_ray_tracing_tlas_ms", |s| s.gpu_ray_tracing_tlas_ms),
        ("gpu_ray_tracing_rays_ms", |s| s.gpu_ray_tracing_rays_ms),
        ("gpu_gi_ms", |s| s.gpu_gi_ms),
        ("gpu_gi_world_prep_ms", |s| s.gpu_gi_world_prep_ms),
        ("gpu_gi_estimate_ms", |s| s.gpu_gi_estimate_ms),
        ("gpu_gi_world_filter_ms", |s| s.gpu_gi_world_filter_ms),
        ("gpu_gi_screen_ms", |s| s.gpu_gi_screen_ms),
        ("gpu_gi_tlas_ms", |s| s.gpu_gi_tlas_ms),
        ("gpu_ssao_ms", |s| s.gpu_ssao_ms),
        ("gpu_ssr_ms", |s| s.gpu_ssr_ms),
        ("gpu_present_ms", |s| s.gpu_present_ms),
    ];
    for &(key, field) in metrics {
        out.insert(key.to_string(), percentile_block(&samples, &mut scratch, field));
    }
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
            "instance_rows": last.map(|s| s.instance_rows),
            "visible_rows": last.map(|s| s.visible_rows),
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

/// `ash_renderer/perf_samples`：原始样本导出（`{"last": N}` 取最近 N 条，缺省 256，上限 [`PerfLedger::CAPACITY`]）。
#[system]
pub(crate) fn perf_samples(In(params): In<Option<Value>>, perf: Res<PerfLedger>) -> BrpResult {
    let p: LastParams = parse_params_or_default(params)?;
    let last = p.last.unwrap_or(256);
    if last > PerfLedger::CAPACITY {
        return Err(invalid_params(format!(
            "last 上限 {}（窗口容量）",
            PerfLedger::CAPACITY
        )));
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

/// `ash_renderer/workload`：变更形态开关写。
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
