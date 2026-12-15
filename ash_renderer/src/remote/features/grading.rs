//! 显示域校色方法族（11.9）：设置读写、TOD 关键帧、预设清单、自动白平衡现状。
//!
//! 与 egui「颜色」页同源：两边写同一份 [`ColorGradingSettings`]。方法只改资源，
//! GPU 侧等下一帧 `write_slot_ubos` 落盘（`enabled=false` 时下一帧参数即中性）。
//!
//! - `color_grading_get` / `color_grading_set`：整体设置（含嵌套 `tod`）；
//! - `tod_grade_get` / `tod_grade_set`：只碰 TOD（开关 + 5 条关键帧）；
//! - `auto_wb_get`：自动白平衡设置、当前增益、最近 CbCr 均值与是否已起振；
//! - `grading_presets_list`：预设清单（面板下拉用）。
//!
//! `color_grading_set` 是**部分更新**：只写传入字段，未传字段保持当前值。

use bevy::{prelude::*, remote::BrpResult};
use serde::Deserialize;
use serde_json::{json, Value};

use ash_macros::system;

use crate::remote::common::params::{invalid_params, parse_params_or_default, res, res_mut};
use crate::render::post_config::{TodGradeSettings, TodKeyframe, GRADING_PRESETS};
use crate::render::{AutoWbState, ColorGradingSettings, TodGradeState};

/// `color_grading_set` 的可省字段（全缺省 = 不改）。
#[derive(Deserialize, Default)]
struct SetParams {
    enabled: Option<bool>,
    strength: Option<f32>,
    temperature_k: Option<f32>,
    tint: Option<f32>,
    contrast: Option<f32>,
    contrast_pivot: Option<f32>,
    saturation: Option<f32>,
    ev_offset: Option<f32>,
    lift: Option<[f32; 3]>,
    gamma: Option<[f32; 3]>,
    gain: Option<[f32; 3]>,
    auto_wb: Option<AutoWbParams>,
    tod: Option<TodParams>,
}

#[derive(Deserialize, Default)]
struct AutoWbParams {
    enabled: Option<bool>,
    strength: Option<f32>,
    limit: Option<f32>,
    rate: Option<f32>,
    mood_gate_low_deg: Option<f32>,
    mood_gate_high_deg: Option<f32>,
}

/// TOD 部分更新；`keyframes` 若给出必须是 5 条（可只写单条的部分字段）。
#[derive(Deserialize, Default)]
struct TodParams {
    enabled: Option<bool>,
    keyframes: Option<Vec<KeyframeParams>>,
}

#[derive(Deserialize, Default)]
struct KeyframeParams {
    elevation_deg: Option<f32>,
    temperature_k: Option<f32>,
    ev: Option<f32>,
    contrast: Option<f32>,
    saturation: Option<f32>,
}

/// `ash_renderer/color_grading_get`：读当前设置（含 TOD 与自动白平衡）。
#[system]
pub(crate) fn color_grading_get(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let _: SetParams = parse_params_or_default(params)?;
    let s = res::<ColorGradingSettings>(world)?;
    Ok(settings_json(s))
}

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

/// `ash_renderer/color_grading_set`：部分更新设置。
///
/// 请求示例：`{"enabled":true,"strength":0.8,"temperature_k":400,"auto_wb":{"enabled":true}}`。
/// `enabled=true` 而所有参数仍中性时画面仍逐位不变（shader 整段旁路）。
///
/// # Errors
/// 参数为空/字段类型不对，或 `keyframes` 不是 5 条、仰角非严格递增。
#[system]
pub(crate) fn color_grading_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: SetParams = parse_params_or_default(params)?;
    {
        let mut s = res_mut::<ColorGradingSettings>(world)?;
        if let Some(v) = p.enabled {
            s.enabled = v;
        }
        if let Some(v) = p.strength {
            s.strength = v;
        }
        if let Some(v) = p.temperature_k {
            s.temperature_k = v;
        }
        if let Some(v) = p.tint {
            s.tint = v;
        }
        if let Some(v) = p.contrast {
            s.contrast = v;
        }
        if let Some(v) = p.contrast_pivot {
            s.contrast_pivot = v;
        }
        if let Some(v) = p.saturation {
            s.saturation = v;
        }
        if let Some(v) = p.ev_offset {
            s.ev_offset = v;
        }
        if let Some(v) = p.lift {
            s.lift = v;
        }
        if let Some(v) = p.gamma {
            s.gamma = v;
        }
        if let Some(v) = p.gain {
            s.gain = v;
        }
        if let Some(wb) = p.auto_wb {
            if let Some(v) = wb.enabled {
                s.auto_wb.enabled = v;
            }
            if let Some(v) = wb.strength {
                s.auto_wb.strength = v;
            }
            if let Some(v) = wb.limit {
                s.auto_wb.limit = v;
            }
            if let Some(v) = wb.rate {
                s.auto_wb.rate = v;
            }
            if let Some(v) = wb.mood_gate_low_deg {
                s.auto_wb.mood_gate_low_deg = v;
            }
            if let Some(v) = wb.mood_gate_high_deg {
                s.auto_wb.mood_gate_high_deg = v;
            }
        }
        if let Some(tod) = p.tod {
            apply_tod(&mut s.tod, tod)?;
        }
    }
    let s = res::<ColorGradingSettings>(world)?;
    Ok(settings_json(s))
}

fn apply_tod(tod: &mut TodGradeSettings, p: TodParams) -> Result<(), bevy::remote::BrpError> {
    if let Some(v) = p.enabled {
        tod.enabled = v;
    }
    if let Some(frames) = p.keyframes {
        if frames.len() != tod.keyframes.len() {
            return Err(invalid_params(format!(
                "keyframes 需要 {} 条（当前 {}）",
                tod.keyframes.len(),
                frames.len()
            )));
        }
        let mut next = tod.keyframes;
        for (i, f) in frames.into_iter().enumerate() {
            let k = &mut next[i];
            if let Some(v) = f.elevation_deg {
                k.elevation_deg = v;
            }
            if let Some(v) = f.temperature_k {
                k.temperature_k = v;
            }
            if let Some(v) = f.ev {
                k.ev = v;
            }
            if let Some(v) = f.contrast {
                k.contrast = v;
            }
            if let Some(v) = f.saturation {
                k.saturation = v;
            }
        }
        for w in next.windows(2) {
            if w[0].elevation_deg >= w[1].elevation_deg {
                return Err(invalid_params("keyframes 的 elevation_deg 必须严格递增"));
            }
        }
        tod.keyframes = next;
    }
    Ok(())
}

/// `ash_renderer/tod_grade_get`：太阳仰角 + 当前插值输出 + 关键帧表。
#[system]
pub(crate) fn tod_grade_get(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let _: SetParams = parse_params_or_default(params)?;
    let settings = res::<ColorGradingSettings>(world)?;
    let state = res::<TodGradeState>(world)?;
    Ok(json!({
        "enabled": settings.tod.enabled,
        "elevation_deg": state.elevation_deg,
        "interpolated": {
            "temperature_k": state.output.temperature_k,
            "ev": state.output.ev,
            "contrast": state.output.contrast,
            "saturation": state.output.saturation,
        },
        "keyframes": settings.tod.keyframes.iter().map(keyframe_json).collect::<Vec<_>>(),
    }))
}

/// `ash_renderer/tod_grade_set`：只改 TOD（开关 / 5 条关键帧），不动手调字段。
#[system]
pub(crate) fn tod_grade_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: TodParams = parse_params_or_default(params)?;
    {
        let mut s = res_mut::<ColorGradingSettings>(world)?;
        apply_tod(&mut s.tod, p)?;
    }
    let s = res::<ColorGradingSettings>(world)?;
    Ok(tod_json(&s.tod))
}

/// `ash_renderer/auto_wb_get`：自动白平衡设置 + 当前增益 + 最近 CbCr 均值。
#[system]
pub(crate) fn auto_wb_get(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let _: SetParams = parse_params_or_default(params)?;
    let s = res::<ColorGradingSettings>(world)?;
    let st = res::<AutoWbState>(world)?;
    Ok(json!({
        "enabled": s.auto_wb.enabled,
        "strength": s.auto_wb.strength,
        "limit": s.auto_wb.limit,
        "rate": s.auto_wb.rate,
        "gain": st.gain,
        "primed": st.primed,
        "mean_cb": st.mean_cb,
        "mean_cr": st.mean_cr,
    }))
}

/// `ash_renderer/auto_wb_set`：自动白平衡部分更新（只写传入字段）。
#[system]
pub(crate) fn auto_wb_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: AutoWbParams = parse_params_or_default(params)?;
    {
        let mut s = res_mut::<ColorGradingSettings>(world)?;
        if let Some(v) = p.enabled {
            s.auto_wb.enabled = v;
        }
        if let Some(v) = p.strength {
            s.auto_wb.strength = v;
        }
        if let Some(v) = p.limit {
            s.auto_wb.limit = v;
        }
        if let Some(v) = p.rate {
            s.auto_wb.rate = v;
        }
        if let Some(v) = p.mood_gate_low_deg {
            s.auto_wb.mood_gate_low_deg = v;
        }
        if let Some(v) = p.mood_gate_high_deg {
            s.auto_wb.mood_gate_high_deg = v;
        }
    }
    auto_wb_get(In(None), world)
}

/// `ash_renderer/grading_presets_list`：预设清单（名称/中文名/参数）。
#[system]
pub(crate) fn grading_presets_list(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let _: SetParams = parse_params_or_default(params)?;
    let _ = world;
    Ok(json!({
        "presets": GRADING_PRESETS.iter().map(|p| json!({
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
