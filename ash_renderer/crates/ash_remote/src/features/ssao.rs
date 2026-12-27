//! 屏幕空间环境光遮蔽协议壳：`ssao_set` / `ssao_stats` / `ssao_dump`。
//!
//! 本模块只负责 JSON 参数解析、调用 `render` 暴露的 SSAO 控制面与拼装返回 JSON，
//! 不直接接触 `Context`、`SsaoTargets`、`readback_*` 或抽样统计细节。

use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde::Deserialize;
use serde_json::{json, Value};

use ash_macros::system;

use crate::common::params::{
    internal_err, parse_params, parse_params_or_default, port_err,
};
use ash_render_features::ssao_port::{
    apply_ssao_settings, read_ssao_dump, read_ssao_stats, SsaoSettingsPatch,
};

/// `ssao_set` 的可省字段（全缺省 = 不改任何字段）。
#[derive(Deserialize, Default)]
struct SetParams {
    enabled: Option<bool>,
    radius_m: Option<f32>,
    bias: Option<f32>,
    intensity: Option<f32>,
    steps: Option<u32>,
    full_res: Option<bool>,
    freeze_rotation: Option<bool>,
    direct_ao_strength: Option<f32>,
}

/// `ssao_stats` 的可省字段。
#[derive(Deserialize, Default)]
struct StatsParams {
    slot: Option<u32>,
    rect: Option<[u32; 4]>,
}

/// `ssao_dump` 的参数：写盘路径 + 可选帧槽。
#[derive(Deserialize)]
struct DumpParams {
    path: String,
    slot: Option<u32>,
}

/// `ash_renderer/ssao_set`：SSAO 开关与采样参数。
#[system]
pub(crate) fn ssao_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: SetParams = parse_params_or_default(params)?;
    let patch = SsaoSettingsPatch {
        enabled: p.enabled,
        radius_m: p.radius_m,
        bias: p.bias,
        intensity: p.intensity,
        steps: p.steps,
        full_res: p.full_res,
        freeze_rotation: p.freeze_rotation,
        direct_ao_strength: p.direct_ao_strength,
    };
    let settings = apply_ssao_settings(world, patch).map_err(port_err)?;
    Ok(json!({
        "enabled": settings.enabled,
        "radius_m": settings.radius_m,
        "bias": settings.bias,
        "intensity": settings.intensity,
        "steps": settings.steps,
        "full_res": settings.full_res,
        "freeze_rotation": settings.freeze_rotation,
        "direct_ao_strength": settings.direct_ao_strength,
    }))
}

/// `ash_renderer/ssao_stats`：SSAO 参数、`ssao_ms` 与 AO 图读数。
#[system]
pub(crate) fn ssao_stats(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: StatsParams = parse_params_or_default(params)?;
    let s = read_ssao_stats(world, p.slot, p.rect).map_err(port_err)?;
    let mut obj = json!({
        "enabled": s.settings.enabled,
        "radius_m": s.settings.radius_m,
        "bias": s.settings.bias,
        "intensity": s.settings.intensity,
        "steps": s.settings.steps,
        "full_res": s.settings.full_res,
        "freeze_rotation": s.settings.freeze_rotation,
        "direct_ao_strength": s.settings.direct_ao_strength,
        "ssao_ms": s.ssao_ms,
        "mean_ao": s.mean_ao,
        "min_ao": s.min_ao,
        "max_ao": s.max_ao,
        "dark_ratio": s.dark_ratio,
        "dark_ao_threshold": s.dark_ao_threshold,
        "extent": { "width": s.extent.0, "height": s.extent.1 },
        "region": { "x": s.region.0, "y": s.region.1, "width": s.region.2, "height": s.region.3 },
        "slot": s.slot,
        "written": s.written,
    });
    if let (Some(stride), Some(map)) = (s.sample_stride, obj.as_object_mut()) {
        map.insert("sample_stride".to_string(), json!(stride));
    }
    Ok(obj)
}

/// `ash_renderer/ssao_dump`：把全分辨率 AO 图按行原样写成小端 `f32` 原始文件。
#[system]
pub(crate) fn ssao_dump(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: DumpParams = parse_params(params, "params 缺失：需要 path")?;
    let dump = read_ssao_dump(world, p.slot).map_err(port_err)?;
    std::fs::write(&p.path, &dump.bytes).map_err(internal_err("写 AO 原始文件失败"))?;
    Ok(json!({
        "path": p.path,
        "bytes": dump.bytes.len(),
        "extent": { "width": dump.extent.0, "height": dump.extent.1 },
        "slot": dump.slot,
        "written": dump.written,
    }))
}
