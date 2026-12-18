//! 屏幕空间反射协议壳：`ssr_set` / `ssr_stats`。
//!
//! 仅负责 JSON 参数解包与强类型控制面快照序列化，核心校验与 2D 4×4 统计收归
//! `render/passes/reflection/port/`。

use ash_macros::system;
use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use crate::remote::common::params::{parse_params_or_default, port_err};
use crate::render::reflection_port::{
    apply_ssr_settings, read_ssr_stats, SsrSetParams, SsrStatsParams,
};

#[system]
pub(crate) fn ssr_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: SsrSetParams = parse_params_or_default(params)?;
    let s = apply_ssr_settings(p, world).map_err(port_err)?;
    Ok(json!({
        "enabled": s.enabled,
        "steps": s.steps,
        "max_distance_m": s.max_distance_m,
        "thickness_m": s.thickness_m,
        "roughness_cutoff": s.roughness_cutoff,
        "edge_fade": s.edge_fade,
        "intensity": s.intensity,
        "temporal": s.temporal,
        "temporal_weight": s.temporal_weight,
        "scale": s.scale,
    }))
}

#[system]
pub(crate) fn ssr_stats(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: SsrStatsParams = parse_params_or_default(params)?;
    let snap = read_ssr_stats(p, world).map_err(port_err)?;
    let s = snap.settings;
    let mut obj = json!({
        "enabled": s.enabled,
        "steps": s.steps,
        "max_distance_m": s.max_distance_m,
        "thickness_m": s.thickness_m,
        "roughness_cutoff": s.roughness_cutoff,
        "edge_fade": s.edge_fade,
        "intensity": s.intensity,
        "temporal": s.temporal,
        "temporal_weight": s.temporal_weight,
        "scale": s.scale,
        "ssr_ms": snap.ssr_ms,
        "hit_ratio": snap.hit_ratio,
        "mean_w": snap.mean_w,
        "extent": { "width": snap.extent.0, "height": snap.extent.1 },
        "full_extent": { "width": snap.full_extent.0, "height": snap.full_extent.1 },
        "region": {
            "x": snap.region.0,
            "y": snap.region.1,
            "width": snap.region.2,
            "height": snap.region.3,
        },
        "slot": snap.slot,
        "written": snap.written,
    });
    if let (Some(stride), Some(map)) = (snap.sample_stride, obj.as_object_mut()) {
        map.insert("hit_threshold".to_owned(), json!(snap.hit_threshold));
        map.insert("sample_stride".to_owned(), json!(stride));
    }
    Ok(obj)
}
