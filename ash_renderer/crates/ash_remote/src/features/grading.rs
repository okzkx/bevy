//! 显示域校色协议薄壳：`color_grading_get`/`set`、`tod_grade_get`/`set`、`auto_wb_get`/`set`、
//! `grading_presets_list`。全部原子校验与 `is_finite` 守卫均委托 [`ash_render_skeleton::post_port`]。

use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use ash_macros::system;

use crate::common::params::{parse_params_or_default, port_err};
use ash_render_skeleton::post_config::{TodGradeSettings, TodKeyframe};
use ash_render_skeleton::post_port::{
    apply_auto_wb_settings, apply_color_grading_settings, apply_tod_grade_settings,
    list_grading_presets, read_auto_wb_snapshot, read_color_grading_settings,
    read_tod_grade_snapshot, AutoWbPatch, AutoWbSnapshot, ColorGradingSetParams, TodPatch,
};
use ash_render_skeleton::ColorGradingSettings;

fn settings_json(s: &ColorGradingSettings) -> Value {
    json!({
        "enabled": s.enabled,
        "strength": s.strength,
        "temperature_k": s.temperature_k,
        "tint": s.tint,
        "contrast": s.contrast,
        "contrast_pivot": s.contrast_pivot,
        "saturation": s.saturation,
        "ev_offset": s.ev_offset,
        "lift": s.lift,
        "gamma": s.gamma,
        "gain": s.gain,
        "auto_wb": {
            "enabled": s.auto_wb.enabled,
            "strength": s.auto_wb.strength,
            "limit": s.auto_wb.limit,
            "rate": s.auto_wb.rate,
            "mood_gate_low_deg": s.auto_wb.mood_gate_low_deg,
            "mood_gate_high_deg": s.auto_wb.mood_gate_high_deg,
        },
        "tod": tod_json(&s.tod),
    })
}

fn tod_json(tod: &TodGradeSettings) -> Value {
    json!({
        "enabled": tod.enabled,
        "keyframes": tod.keyframes.iter().map(keyframe_json).collect::<Vec<_>>(),
    })
}

fn keyframe_json(k: &TodKeyframe) -> Value {
    json!({
        "elevation_deg": k.elevation_deg,
        "temperature_k": k.temperature_k,
        "ev": k.ev,
        "contrast": k.contrast,
        "saturation": k.saturation,
    })
}

fn auto_wb_json(snap: AutoWbSnapshot) -> Value {
    json!({
        "enabled": snap.enabled,
        "strength": snap.strength,
        "limit": snap.limit,
        "rate": snap.rate,
        "gain": snap.gain,
        "primed": snap.primed,
        "mean_cb": snap.mean_cb,
        "mean_cr": snap.mean_cr,
    })
}

/// `ash_renderer/color_grading_get`：读当前设置（含 TOD 与自动白平衡）。
#[system]
pub(crate) fn color_grading_get(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let _: ColorGradingSetParams = parse_params_or_default(params)?;
    let s = read_color_grading_settings(world).map_err(port_err)?;
    Ok(settings_json(&s))
}

/// `ash_renderer/color_grading_set`：全量原子校验后部分更新设置。
#[system]
pub(crate) fn color_grading_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: ColorGradingSetParams = parse_params_or_default(params)?;
    let s = apply_color_grading_settings(p, world).map_err(port_err)?;
    Ok(settings_json(&s))
}

/// `ash_renderer/tod_grade_get`：太阳仰角 + 当前插值输出 + 关键帧表。
#[system]
pub(crate) fn tod_grade_get(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let _: ColorGradingSetParams = parse_params_or_default(params)?;
    let snap = read_tod_grade_snapshot(world).map_err(port_err)?;
    Ok(json!({
        "enabled": snap.enabled,
        "elevation_deg": snap.elevation_deg,
        "outdoor_factor": snap.outdoor_factor,
        "interpolated": {
            "temperature_k": snap.interpolated.temperature_k,
            "ev": snap.interpolated.ev,
            "contrast": snap.interpolated.contrast,
            "saturation": snap.interpolated.saturation,
        },
        "keyframes": snap.keyframes.iter().map(keyframe_json).collect::<Vec<_>>(),
    }))
}

/// `ash_renderer/tod_grade_set`：原子校验并仅更新 TOD（开关 / 5 条关键帧）。
#[system]
pub(crate) fn tod_grade_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: TodPatch = parse_params_or_default(params)?;
    let tod = apply_tod_grade_settings(p, world).map_err(port_err)?;
    Ok(tod_json(&tod))
}

/// `ash_renderer/auto_wb_get`：自动白平衡设置 + 当前增益 + 最近 CbCr 均值。
#[system]
pub(crate) fn auto_wb_get(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let _: ColorGradingSetParams = parse_params_or_default(params)?;
    let snap = read_auto_wb_snapshot(world).map_err(port_err)?;
    Ok(auto_wb_json(snap))
}

/// `ash_renderer/auto_wb_set`：原子校验并部分更新自动白平衡。
#[system]
pub(crate) fn auto_wb_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: AutoWbPatch = parse_params_or_default(params)?;
    let snap = apply_auto_wb_settings(p, world).map_err(port_err)?;
    Ok(auto_wb_json(snap))
}

/// `ash_renderer/grading_presets_list`：预设清单（名称/中文名/参数）。
#[system]
pub(crate) fn grading_presets_list(In(params): In<Option<Value>>, _world: &mut World) -> BrpResult {
    let _: ColorGradingSetParams = parse_params_or_default(params)?;
    Ok(json!({
        "presets": list_grading_presets().iter().map(|p| json!({
            "name": p.name,
            "label": p.label,
            "temperature_k": p.temperature_k,
            "tint": p.tint,
            "contrast": p.contrast,
            "saturation": p.saturation,
            "lift": p.lift,
            "gamma": p.gamma,
            "gain": p.gain,
        })).collect::<Vec<_>>(),
    }))
}
