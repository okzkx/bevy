//! 画面设置协议薄壳：`bloom_set`、`smaa_set`、`exposure_set`/`exposure_get`、`set_render_mode`。
//! 全部原子校验与 GPU 状态同步读回均委托 [`ash_render_base::post_port`]。

use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use ash_macros::system;

use crate::common::params::{invalid_params, parse_enabled, parse_params, port_err};
use ash_render_base::post_config::{ExposureMode, TonemapCurve};
use ash_render_base::post_port::{
    apply_bloom_settings, apply_exposure_settings, apply_smaa_settings, read_exposure_snapshot,
    BloomSetParams, ExposureSetParams, ExposureStateReading,
};
use ash_render_base::BloomSettings;
use ash_render_core::{ExposureSettings, RenderMode};

pub(crate) fn curve_name(curve: TonemapCurve) -> &'static str {
    match curve {
        TonemapCurve::Narkowicz => "narkowicz",
        TonemapCurve::FilamentAces => "filament",
    }
}

pub(crate) fn exposure_mode_name(mode: ExposureMode) -> &'static str {
    match mode {
        ExposureMode::Manual => "manual",
        ExposureMode::Auto => "auto",
    }
}

pub(crate) fn bloom_settings_json(s: &BloomSettings) -> Value {
    json!({
        "enabled": s.enabled,
        "strength": s.strength,
        "tonemap": s.tonemap,
        "curve": curve_name(s.curve),
        "gain": s.gain,
        "tonemap_strength": s.tonemap_strength,
    })
}

pub(crate) fn exposure_json(
    settings: &ExposureSettings,
    state: Option<ExposureStateReading>,
) -> Value {
    let mut out = json!({
        "mode": exposure_mode_name(settings.mode),
        "key": settings.key,
        "min_scale": settings.min_scale,
        "max_scale": settings.max_scale,
        "rate_brighten": settings.rate_brighten,
        "rate_darken": settings.rate_darken,
    });
    if let Some(st) = state {
        out["adapted_log2"] = json!(st.adapted_log2);
        out["scale"] = json!(st.scale);
        out["avg_log2"] = json!(st.avg_log2);
        out["initialized"] = json!(st.initialized);
    }
    out
}

/// `ash_renderer/bloom_set`：原子校验并更新 Bloom / Tonemap 参数（回显含 `tonemap_strength`）。
#[system]
pub(crate) fn bloom_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: BloomSetParams = parse_params(
        params,
        "params 缺失：需要 enabled/strength/tonemap/curve/gain/tonemap_strength 之一",
    )?;
    let r = apply_bloom_settings(p, world).map_err(port_err)?;
    let mut applied = serde_json::Map::new();
    if let Some(v) = r.applied_enabled {
        applied.insert("enabled".to_owned(), json!(v));
    }
    if let Some(v) = r.applied_strength {
        applied.insert("strength".to_owned(), json!(v));
    }
    if let Some(v) = r.applied_tonemap {
        applied.insert("tonemap".to_owned(), json!(v));
    }
    if let Some(v) = r.applied_curve {
        applied.insert("curve".to_owned(), json!(curve_name(v)));
    }
    if let Some(v) = r.applied_gain {
        applied.insert("gain".to_owned(), json!(v));
    }
    if let Some(v) = r.applied_tonemap_strength {
        applied.insert("tonemap_strength".to_owned(), json!(v));
    }
    Ok(json!({
        "applied": Value::Object(applied),
        "current": bloom_settings_json(&r.current),
    }))
}

/// `ash_renderer/smaa_set`：SMAA 开关，回写前值。
#[system]
pub(crate) fn smaa_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let enabled = parse_enabled(params)?;
    let r = apply_smaa_settings(enabled, world).map_err(port_err)?;
    Ok(json!({ "enabled": r.enabled, "previous": r.previous }))
}

/// `ash_renderer/exposure_set`：原子校验并更新自动曝光参数。
#[system]
pub(crate) fn exposure_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: ExposureSetParams = parse_params(
        params,
        "params 缺失：需要 mode/key/min_scale/max_scale/rate_brighten/rate_darken 之一",
    )?;
    let r = apply_exposure_settings(p, world).map_err(port_err)?;
    let mut applied = serde_json::Map::new();
    if let Some(v) = r.applied_mode {
        applied.insert("mode".to_owned(), json!(exposure_mode_name(v)));
    }
    if let Some(v) = r.applied_key {
        applied.insert("key".to_owned(), json!(v));
    }
    if let Some(v) = r.applied_min_scale {
        applied.insert("min_scale".to_owned(), json!(v));
    }
    if let Some(v) = r.applied_max_scale {
        applied.insert("max_scale".to_owned(), json!(v));
    }
    if let Some(v) = r.applied_rate_brighten {
        applied.insert("rate_brighten".to_owned(), json!(v));
    }
    if let Some(v) = r.applied_rate_darken {
        applied.insert("rate_darken".to_owned(), json!(v));
    }
    Ok(json!({
        "applied": Value::Object(applied),
        "current": exposure_json(&r.current, None),
    }))
}

/// `ash_renderer/exposure_get`：读设置与最近一次提交槽的适应状态。
#[system]
pub(crate) fn exposure_get(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let snap = read_exposure_snapshot(world).map_err(port_err)?;
    Ok(exposure_json(&snap.settings, Some(snap.state)))
}

/// `ash_renderer/set_render_mode`：着色模式切换（唯一名称表 [`RenderMode::from_name`]）。
#[system]
pub(crate) fn set_render_mode(
    In(params): In<Option<Value>>,
    mut mode: ResMut<'_, RenderMode>,
) -> BrpResult {
    #[derive(serde::Deserialize)]
    struct P {
        mode: String,
    }
    let p: P = parse_params(params, "params 缺失：需要 mode")?;
    *mode = RenderMode::from_name(&p.mode)
        .ok_or_else(|| invalid_params(format!("未知模式 {}：{}", p.mode, RenderMode::NAME_HINT)))?;
    Ok(json!({ "mode": p.mode }))
}
