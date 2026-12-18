//! 显示域校色 / TOD / AutoWB 强类型控制面：全量原子校验（剔除 NaN/Inf、仰角单调与色温域）。

use bevy::prelude::World;
use serde::Deserialize;

use ash_render_core::core::port_error::{port_res, port_res_mut, PortError};

use super::super::config::{
    AutoWbState, AutoWhiteBalanceSettings, ColorGradingSettings, GradingPreset, TodGradeOutput,
    TodGradeSettings, TodGradeState, TodKeyframe, GRADING_PRESETS, POST_PARAM_RANGES,
};

/// `color_grading_set` 的可省字段。
#[derive(Clone, Debug, Default, Deserialize)]
pub struct ColorGradingSetParams {
    pub enabled: Option<bool>,
    pub strength: Option<f32>,
    pub temperature_k: Option<f32>,
    pub tint: Option<f32>,
    pub contrast: Option<f32>,
    pub contrast_pivot: Option<f32>,
    pub saturation: Option<f32>,
    pub ev_offset: Option<f32>,
    pub lift: Option<[f32; 3]>,
    pub gamma: Option<[f32; 3]>,
    pub gain: Option<[f32; 3]>,
    pub auto_wb: Option<AutoWbPatch>,
    pub tod: Option<TodPatch>,
}

/// AutoWB 部分更新补丁。
#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct AutoWbPatch {
    pub enabled: Option<bool>,
    pub strength: Option<f32>,
    pub limit: Option<f32>,
    pub rate: Option<f32>,
    pub mood_gate_low_deg: Option<f32>,
    pub mood_gate_high_deg: Option<f32>,
}

/// TOD 部分更新补丁。
#[derive(Clone, Debug, Default, Deserialize)]
pub struct TodPatch {
    pub enabled: Option<bool>,
    pub keyframes: Option<Vec<TodKeyframePatch>>,
}

/// 单条 TOD 关键帧部分更新补丁。
#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct TodKeyframePatch {
    pub elevation_deg: Option<f32>,
    pub temperature_k: Option<f32>,
    pub ev: Option<f32>,
    pub contrast: Option<f32>,
    pub saturation: Option<f32>,
}

/// `tod_grade_get` 强类型快照。
#[derive(Clone, Debug)]
pub struct TodGradeSnapshot {
    pub enabled: bool,
    pub elevation_deg: f32,
    pub outdoor_factor: f32,
    pub interpolated: TodGradeOutput,
    pub keyframes: [TodKeyframe; 5],
}

/// `auto_wb_get` 强类型快照。
#[derive(Clone, Copy, Debug)]
pub struct AutoWbSnapshot {
    pub enabled: bool,
    pub strength: f32,
    pub limit: f32,
    pub rate: f32,
    pub gain: [f32; 3],
    pub primed: bool,
    pub mean_cb: f32,
    pub mean_cr: f32,
}

fn check_finite(name: &str, v: f32) -> Result<(), PortError> {
    if !v.is_finite() {
        return Err(PortError::invalid_params(format!("{name} 须为有限值")));
    }
    Ok(())
}

fn check_finite_vec3(name: &str, v: [f32; 3], predicate: impl Fn(f32) -> bool, hint: &str) -> Result<(), PortError> {
    for (i, c) in v.iter().copied().enumerate() {
        if !(c.is_finite() && predicate(c)) {
            return Err(PortError::invalid_params(format!("{name}[{i}] {hint}")));
        }
    }
    Ok(())
}

fn validate_and_apply_auto_wb(
    current: &AutoWhiteBalanceSettings,
    p: &AutoWbPatch,
) -> Result<AutoWhiteBalanceSettings, PortError> {
    let mut next = current.clone();
    let r = &POST_PARAM_RANGES;
    if let Some(v) = p.enabled {
        next.enabled = v;
    }
    if let Some(v) = p.strength {
        if !(v.is_finite() && r.auto_wb_strength.contains(&v)) {
            return Err(PortError::invalid_params("auto_wb.strength 须在 [0, 1] 内"));
        }
        next.strength = v;
    }
    if let Some(v) = p.limit {
        if !(v.is_finite() && r.auto_wb_limit_valid.contains(&v)) {
            return Err(PortError::invalid_params("auto_wb.limit 须在 [0, 0.9] 内"));
        }
        next.limit = v;
    }
    if let Some(v) = p.rate {
        if !(v.is_finite() && v >= 0.0) {
            return Err(PortError::invalid_params("auto_wb.rate 须为非负有限值"));
        }
        next.rate = v;
    }
    if let Some(v) = p.mood_gate_low_deg {
        check_finite("auto_wb.mood_gate_low_deg", v)?;
        next.mood_gate_low_deg = v;
    }
    if let Some(v) = p.mood_gate_high_deg {
        check_finite("auto_wb.mood_gate_high_deg", v)?;
        next.mood_gate_high_deg = v;
    }
    if next.mood_gate_low_deg > next.mood_gate_high_deg {
        return Err(PortError::invalid_params(
            "auto_wb.mood_gate_low_deg 不得大于 mood_gate_high_deg",
        ));
    }
    Ok(next)
}

fn validate_and_apply_tod(
    current: &TodGradeSettings,
    p: &TodPatch,
) -> Result<TodGradeSettings, PortError> {
    let mut next = current.clone();
    let r = &POST_PARAM_RANGES;
    if let Some(v) = p.enabled {
        next.enabled = v;
    }
    if let Some(frames) = &p.keyframes {
        if frames.len() != next.keyframes.len() {
            return Err(PortError::invalid_params(format!(
                "keyframes 需要 {} 条（当前 {}）",
                next.keyframes.len(),
                frames.len()
            )));
        }
        for (i, f) in frames.iter().enumerate() {
            let k = &mut next.keyframes[i];
            if let Some(v) = f.elevation_deg {
                if !(v.is_finite() && r.tod_elevation_deg.contains(&v)) {
                    return Err(PortError::invalid_params(format!(
                        "keyframes[{i}].elevation_deg 须在 [-90, 90] 内"
                    )));
                }
                k.elevation_deg = v;
            }
            if let Some(v) = f.temperature_k {
                if !(v.is_finite() && r.tod_temperature_k.contains(&v)) {
                    return Err(PortError::invalid_params(format!(
                        "keyframes[{i}].temperature_k 须在 [1500, 15000] K 绝对色温内"
                    )));
                }
                k.temperature_k = v;
            }
            if let Some(v) = f.ev {
                check_finite(&format!("keyframes[{i}].ev"), v)?;
                k.ev = v;
            }
            if let Some(v) = f.contrast {
                if !(v.is_finite() && v > 0.0) {
                    return Err(PortError::invalid_params(format!(
                        "keyframes[{i}].contrast 须为正有限值"
                    )));
                }
                k.contrast = v;
            }
            if let Some(v) = f.saturation {
                if !(v.is_finite() && v >= 0.0) {
                    return Err(PortError::invalid_params(format!(
                        "keyframes[{i}].saturation 须为非负有限值"
                    )));
                }
                k.saturation = v;
            }
        }
        for w in next.keyframes.windows(2) {
            if w[0].elevation_deg >= w[1].elevation_deg {
                return Err(PortError::invalid_params(
                    "keyframes 的 elevation_deg 必须严格递增",
                ));
            }
        }
    }
    Ok(next)
}

/// 读取当前校色完整设置。
pub fn read_color_grading_settings(world: &World) -> Result<ColorGradingSettings, PortError> {
    Ok(port_res::<ColorGradingSettings>(world)?.clone())
}

/// 原子校验并部分更新校色设置（含嵌套 `auto_wb` / `tod`，任一字段非法绝不留半改脏态）。
///
/// # Errors
/// 任一字段非有限或越界、关键帧数非 5、仰角非严格递增或资源缺席。
pub fn apply_color_grading_settings(
    p: ColorGradingSetParams,
    world: &mut World,
) -> Result<ColorGradingSettings, PortError> {
    let mut next = port_res::<ColorGradingSettings>(world)?.clone();
    let r = &POST_PARAM_RANGES;

    if let Some(v) = p.enabled {
        next.enabled = v;
    }
    if let Some(v) = p.strength {
        if !(v.is_finite() && r.grading_strength.contains(&v)) {
            return Err(PortError::invalid_params("strength 须在 [0, 1] 内"));
        }
        next.strength = v;
    }
    if let Some(v) = p.temperature_k {
        check_finite("temperature_k", v)?;
        next.temperature_k = v;
    }
    if let Some(v) = p.tint {
        if !(v.is_finite() && r.tint.contains(&v)) {
            return Err(PortError::invalid_params("tint 须在 [-1, 1] 内"));
        }
        next.tint = v;
    }
    if let Some(v) = p.contrast {
        if !(v.is_finite() && v > 0.0) {
            return Err(PortError::invalid_params("contrast 须为正有限值"));
        }
        next.contrast = v;
    }
    if let Some(v) = p.contrast_pivot {
        if !(v.is_finite() && v > 0.0 && v < 1.0) {
            return Err(PortError::invalid_params("contrast_pivot 须落在 (0, 1) 内"));
        }
        next.contrast_pivot = v;
    }
    if let Some(v) = p.saturation {
        if !(v.is_finite() && v >= 0.0) {
            return Err(PortError::invalid_params("saturation 须为非负有限值"));
        }
        next.saturation = v;
    }
    if let Some(v) = p.ev_offset {
        check_finite("ev_offset", v)?;
        next.ev_offset = v;
    }
    if let Some(v) = p.lift {
        check_finite_vec3("lift", v, |_| true, "须为有限值")?;
        next.lift = v;
    }
    if let Some(v) = p.gamma {
        check_finite_vec3("gamma", v, |c| c > 0.0, "须为正有限值")?;
        next.gamma = v;
    }
    if let Some(v) = p.gain {
        check_finite_vec3("gain", v, |c| c >= 0.0, "须为非负有限值")?;
        next.gain = v;
    }
    if let Some(wb) = &p.auto_wb {
        next.auto_wb = validate_and_apply_auto_wb(&next.auto_wb, wb)?;
    }
    if let Some(tod) = &p.tod {
        next.tod = validate_and_apply_tod(&next.tod, tod)?;
    }

    // 全部校验通过：一次性原子替换
    *port_res_mut::<ColorGradingSettings>(world)? = next.clone();
    Ok(next)
}

/// 读取当前 TOD 仰角、插值输出与关键帧表。
pub fn read_tod_grade_snapshot(world: &World) -> Result<TodGradeSnapshot, PortError> {
    let settings = port_res::<ColorGradingSettings>(world)?;
    let state = port_res::<TodGradeState>(world)?;
    Ok(TodGradeSnapshot {
        enabled: settings.tod.enabled,
        elevation_deg: state.elevation_deg,
        outdoor_factor: state.outdoor_factor,
        interpolated: state.output,
        keyframes: settings.tod.keyframes,
    })
}

/// 原子更新 TOD 设置（不动手调字段）。
pub fn apply_tod_grade_settings(
    p: TodPatch,
    world: &mut World,
) -> Result<TodGradeSettings, PortError> {
    let next = validate_and_apply_tod(&port_res::<ColorGradingSettings>(world)?.tod, &p)?;
    port_res_mut::<ColorGradingSettings>(world)?.tod = next.clone();
    Ok(next)
}

/// 读取 AutoWB 当前设置与运行态。
pub fn read_auto_wb_snapshot(world: &World) -> Result<AutoWbSnapshot, PortError> {
    let s = port_res::<ColorGradingSettings>(world)?;
    let st = port_res::<AutoWbState>(world)?;
    Ok(AutoWbSnapshot {
        enabled: s.auto_wb.enabled,
        strength: s.auto_wb.strength,
        limit: s.auto_wb.limit,
        rate: s.auto_wb.rate,
        gain: st.gain,
        primed: st.primed,
        mean_cb: st.mean_cb,
        mean_cr: st.mean_cr,
    })
}

/// 原子更新 AutoWB 设置并返回更新后快照。
pub fn apply_auto_wb_settings(
    p: AutoWbPatch,
    world: &mut World,
) -> Result<AutoWbSnapshot, PortError> {
    let next = validate_and_apply_auto_wb(&port_res::<ColorGradingSettings>(world)?.auto_wb, &p)?;
    port_res_mut::<ColorGradingSettings>(world)?.auto_wb = next;
    read_auto_wb_snapshot(world)
}

/// 返回内置调色预设表。
#[must_use]
pub fn list_grading_presets() -> &'static [GradingPreset] {
    GRADING_PRESETS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_grading_port_rejects_nan_and_bad_tod_atomically() {
        let mut world = World::new();
        let initial = ColorGradingSettings::default();
        world.insert_resource(initial.clone());
        world.insert_resource(TodGradeState::default());
        world.insert_resource(AutoWbState::default());

        // 前序合法字段 + 末位 NaN TOD 温度 → 必须整批拒收、不留半改脏态
        let err = apply_color_grading_settings(
            ColorGradingSetParams {
                enabled: Some(false),
                contrast: Some(1.5),
                tod: Some(TodPatch {
                    enabled: Some(false),
                    keyframes: Some(vec![
                        TodKeyframePatch {
                            temperature_k: Some(f32::NAN),
                            ..Default::default()
                        },
                        TodKeyframePatch::default(),
                        TodKeyframePatch::default(),
                        TodKeyframePatch::default(),
                        TodKeyframePatch::default(),
                    ]),
                }),
                ..Default::default()
            },
            &mut world,
        )
        .unwrap_err();
        assert!(matches!(err, PortError::InvalidParams(_)));
        assert_eq!(*world.resource::<ColorGradingSettings>(), initial);

        // 非递增仰角拒绝
        let err2 = apply_tod_grade_settings(
            TodPatch {
                enabled: Some(true),
                keyframes: Some(vec![
                    TodKeyframePatch {
                        elevation_deg: Some(10.0),
                        ..Default::default()
                    },
                    TodKeyframePatch {
                        elevation_deg: Some(10.0),
                        ..Default::default()
                    },
                    TodKeyframePatch::default(),
                    TodKeyframePatch::default(),
                    TodKeyframePatch::default(),
                ]),
            },
            &mut world,
        )
        .unwrap_err();
        assert!(matches!(err2, PortError::InvalidParams(_)));
        assert_eq!(*world.resource::<ColorGradingSettings>(), initial);

        // mood_gate low > high 拒绝
        let err3 = apply_auto_wb_settings(
            AutoWbPatch {
                mood_gate_low_deg: Some(50.0),
                mood_gate_high_deg: Some(20.0),
                ..Default::default()
            },
            &mut world,
        )
        .unwrap_err();
        assert!(matches!(err3, PortError::InvalidParams(_)));
        assert_eq!(*world.resource::<ColorGradingSettings>(), initial);
    }
}
