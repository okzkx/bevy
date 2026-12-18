//! 环境光照（IBL）协议壳：`ibl_set` / `ibl_stats` / `ibl_census`。
//!
//! 仅负责 JSON 参数解包与强类型控制面快照序列化，核心校验与回读逻辑全部在 `render::passes::ibl::port`。

use ash_macros::system;
use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use crate::remote::common::params::{invalid_params, parse_params, port_err};
use crate::render::ibl_port::{
    apply_ibl_settings, read_ibl_census, read_ibl_stats, IblCensusParams, IblCensusSnapshot,
    IblSetParams, IblSettingsSnapshot,
};

fn settings_json(s: IblSettingsSnapshot) -> Value {
    json!({
        "enabled": s.enabled,
        "intensity": s.intensity,
        "mode": s.mode,
        "diffuse_mode": s.diffuse_mode,
    })
}

#[system]
pub(crate) fn ibl_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: serde_json::Map<String, Value> = parse_params(
        params,
        "params 缺失：需要 enabled/intensity/diffuse_mode 之一",
    )?;
    let enabled = match p.get("enabled") {
        Some(v) => Some(v.as_bool().ok_or_else(|| invalid_params("enabled 非布尔"))?),
        None => None,
    };
    let intensity = match p.get("intensity") {
        Some(v) => Some(
            v.as_f64()
                .ok_or_else(|| invalid_params("intensity 非数值"))? as f32,
        ),
        None => None,
    };
    let diffuse_mode = match p.get("diffuse_mode") {
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| invalid_params("diffuse_mode 非字符串"))?
                .to_owned(),
        ),
        None => None,
    };

    let result = apply_ibl_settings(
        IblSetParams {
            enabled,
            intensity,
            diffuse_mode,
        },
        world,
    )
    .map_err(port_err)?;

    let mut applied = serde_json::Map::new();
    if let Some(v) = result.applied_enabled {
        applied.insert("enabled".to_owned(), json!(v));
    }
    if let Some(v) = result.applied_intensity {
        applied.insert("intensity".to_owned(), json!(v));
    }
    if let Some(v) = result.applied_diffuse_mode {
        applied.insert("diffuse_mode".to_owned(), json!(v));
    }
    Ok(json!({
        "applied": Value::Object(applied),
        "current": settings_json(result.current),
    }))
}

#[system]
pub(crate) fn ibl_stats(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let snap = read_ibl_stats(world).map_err(port_err)?;
    let settings = settings_json(snap.settings);
    let Some(gpu) = snap.gpu else {
        return Ok(json!({ "settings": settings, "gpu": "Vulkan 资源缺席" }));
    };
    let mut directions = serde_json::Map::new();
    for sample in gpu.probe16.directions {
        directions.insert(
            sample.name.to_owned(),
            json!({ "bucket": sample.bucket, "E": sample.irradiance }),
        );
    }
    Ok(json!({
        "settings": settings,
        "sh_l2": gpu.sh_l2,
        "probe16": {
            "resolution": gpu.probe16.resolution,
            "buckets": gpu.probe16.buckets,
            "directions": directions,
            "center_energy": gpu.probe16.center_energy,
        },
        "self_check": {
            "valid": gpu.self_check.valid,
            "l0_rel_error": gpu.self_check.l0_rel_error,
            "normal_max_rel_error": gpu.self_check.normal_max_rel_error,
            "normal_rel_errors": gpu.self_check.normal_rel_errors,
        },
        "capture": {
            "count": gpu.capture.count,
            "last_hash": gpu.capture.last_hash,
            "last_capture_gpu_ms": gpu.capture.last_capture_gpu_ms,
            "window_max_gpu_ms": gpu.capture.window_max_gpu_ms,
        },
        "gpu_lighting_ms_p50": gpu.gpu_lighting_ms_p50,
    }))
}

#[system]
pub(crate) fn ibl_census(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: IblCensusParams = parse_params(params, "params 缺失：需要对象（mip 可选）")?;
    let snap = read_ibl_census(p, world).map_err(port_err)?;
    Ok(match snap {
        IblCensusSnapshot::Probe {
            buckets,
            resolution,
            values,
            centers,
        } => json!({
            "probe": true,
            "buckets": buckets,
            "resolution": resolution,
            "values": values,
            "centers": centers,
        }),
        IblCensusSnapshot::LutRow { row, a, b } => json!({
            "lut": true,
            "row": row,
            "a": a,
            "b": b,
        }),
        IblCensusSnapshot::LutSummary {
            min,
            max,
            non_finite,
            bad_pixels,
        } => {
            let bad: Vec<Value> = bad_pixels
                .into_iter()
                .map(|px| json!({ "xy": px.xy, "bits": px.bits }))
                .collect();
            json!({
                "lut": true,
                "min": min,
                "max": max,
                "non_finite": non_finite,
                "bad_pixels": bad,
            })
        }
        IblCensusSnapshot::Cube { mip, size, faces } => {
            let rows: Vec<Value> = faces
                .into_iter()
                .map(|f| {
                    json!({
                        "face": f.face,
                        "min": f.min,
                        "max": f.max,
                        "mean": f.mean,
                        "non_finite": f.non_finite,
                        "center_rgb": f.center_rgb,
                    })
                })
                .collect();
            json!({ "mip": mip, "size": size, "faces": rows })
        }
    })
}
