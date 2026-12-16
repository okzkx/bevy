//! 仰角预配置校色（TOD）：按太阳高度角在 5 条关键帧之间插值色温/曝光/对比/饱和。
//!
//! 量纲契约：`TodKeyframe.temperature_k` 与 `TodGradeOutput.temperature_k` 均为**绝对开尔文 K**
//! （D65 中性基准 = `6500K`），经唯一换算口 [`TodGradeOutput::to_effective`] 转为相对偏移量。

use bevy::prelude::Resource;

use super::auto_wb::REFERENCE_WHITE_KELVIN;
use super::color_grading::EffectiveGrading;

/// 一条 TOD 关键帧（仰角单位：度；色温单位：绝对开尔文 K；EV 乘在曝光倍数上）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TodKeyframe {
    /// 太阳高度角（度，`-90..=90`）。
    pub elevation_deg: f32,
    /// 绝对色温 K（6500K 为 D65 中性基准；值越低越暖，如 2600K 晨昏、7000K 正午）。
    pub temperature_k: f32,
    /// 曝光偏移 EV。
    pub ev: f32,
    /// 对比。
    pub contrast: f32,
    /// 饱和。
    pub saturation: f32,
}

/// 5 条默认关键帧：深夜暖而亮（1600K/+1.5EV），晨昏偏暖，正午中性偏冷。
pub const DEFAULT_KEYFRAMES: [TodKeyframe; 5] = [
    TodKeyframe {
        elevation_deg: -90.0,
        temperature_k: 1600.0,
        ev: 1.5,
        contrast: 1.05,
        saturation: 1.15,
    },
    TodKeyframe {
        elevation_deg: -6.0,
        temperature_k: 2600.0,
        ev: 0.6,
        contrast: 1.08,
        saturation: 1.15,
    },
    TodKeyframe {
        elevation_deg: 6.0,
        temperature_k: 4800.0,
        ev: 0.1,
        contrast: 1.1,
        saturation: 1.1,
    },
    TodKeyframe {
        elevation_deg: 30.0,
        temperature_k: 6200.0,
        ev: 0.0,
        contrast: 1.06,
        saturation: 1.05,
    },
    TodKeyframe {
        elevation_deg: 90.0,
        temperature_k: 7000.0,
        ev: -0.05,
        contrast: 1.06,
        saturation: 1.0,
    },
];

/// 关键帧组（固定 5 条，仰角严格递增；嵌入 [`super::ColorGradingSettings`]，非独立 ECS Resource）。
#[derive(Debug, Clone, PartialEq)]
pub struct TodGradeSettings {
    /// 开关（默认开：按仰角关键帧接管；关时手调字段接管）。
    pub enabled: bool,
    /// 5 条关键帧（顺序固定，仰角升序，区间外按端点夹取）。
    pub keyframes: [TodKeyframe; 5],
}

impl Default for TodGradeSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            keyframes: DEFAULT_KEYFRAMES,
        }
    }
}

/// 某仰角下的插值结果（中性 = `6500K, 0EV, 1.0, 1.0`，与 [`DEFAULT_KEYFRAMES`] 同为绝对色温 K）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TodGradeOutput {
    /// 绝对色温 K（6500K 为 D65 中性基准）。
    pub temperature_k: f32,
    pub ev: f32,
    pub contrast: f32,
    pub saturation: f32,
}

impl Default for TodGradeOutput {
    fn default() -> Self {
        Self {
            temperature_k: REFERENCE_WHITE_KELVIN,
            ev: 0.0,
            contrast: 1.0,
            saturation: 1.0,
        }
    }
}

impl TodGradeOutput {
    /// 是否中性四元组（绝对色温为 D65 6500K、EV=0、对比=1、饱和=1）。
    #[must_use]
    pub fn is_neutral(&self) -> bool {
        (self.temperature_k - REFERENCE_WHITE_KELVIN).abs() < 1e-3
            && self.ev.abs() < 1e-6
            && (self.contrast - 1.0).abs() < 1e-6
            && (self.saturation - 1.0).abs() < 1e-6
    }

    /// 转成 [`EffectiveGrading`]（将绝对色温 K 统一换算为相对 6500K 的偏移量，正暖负冷）。
    #[must_use]
    pub fn to_effective(self) -> EffectiveGrading {
        EffectiveGrading {
            temperature_k: REFERENCE_WHITE_KELVIN - self.temperature_k,
            ev: self.ev,
            contrast: self.contrast,
            saturation: self.saturation,
        }
    }
}

impl TodGradeSettings {
    /// 按仰角线性插值；关键帧已按仰角升序，区间外夹取端点。
    #[must_use]
    pub fn evaluate(&self, elevation_deg: f32) -> TodGradeOutput {
        let kfs = &self.keyframes;
        let x = if elevation_deg.is_finite() {
            elevation_deg
        } else {
            0.0
        };
        if x <= kfs[0].elevation_deg {
            return to_output(kfs[0]);
        }
        if x >= kfs[kfs.len() - 1].elevation_deg {
            return to_output(kfs[kfs.len() - 1]);
        }
        for w in kfs.windows(2) {
            let (a, b) = (w[0], w[1]);
            if x >= a.elevation_deg && x <= b.elevation_deg {
                let span = (b.elevation_deg - a.elevation_deg).max(1e-6);
                let t = ((x - a.elevation_deg) / span).clamp(0.0, 1.0);
                return TodGradeOutput {
                    temperature_k: a.temperature_k + (b.temperature_k - a.temperature_k) * t,
                    ev: a.ev + (b.ev - a.ev) * t,
                    contrast: a.contrast + (b.contrast - a.contrast) * t,
                    saturation: a.saturation + (b.saturation - a.saturation) * t,
                };
            }
        }
        to_output(kfs[kfs.len() - 1])
    }
}

fn to_output(k: TodKeyframe) -> TodGradeOutput {
    TodGradeOutput {
        temperature_k: k.temperature_k,
        ev: k.ev,
        contrast: k.contrast,
        saturation: k.saturation,
    }
}

/// 帧侧状态（`update_tod_grade` 写；校色备料读）。
#[derive(Debug, Clone, Default, Resource)]
pub struct TodGradeState {
    /// 本帧插值结果（`enabled=false` 时为 D65 中性）。
    pub output: TodGradeOutput,
    /// 本帧仰角（度，调试/BRP 读数）。
    pub elevation_deg: f32,
}

impl TodGradeState {
    /// 由设置 + 仰角重算（`enabled=false` → D65 中性）。
    pub fn refresh(&mut self, settings: &TodGradeSettings, elevation_deg: f32) {
        self.elevation_deg = elevation_deg;
        self.output = if settings.enabled {
            settings.evaluate(elevation_deg)
        } else {
            TodGradeOutput::default()
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_state_is_neutral() {
        let s = TodGradeSettings {
            enabled: false,
            ..TodGradeSettings::default()
        };
        let mut st = TodGradeState::default();
        st.refresh(&s, 45.0);
        assert!(st.output.is_neutral());
        assert!((st.elevation_deg - 45.0).abs() < 1e-6);
    }

    #[test]
    fn keyframes_are_sorted_and_defaults_valid() {
        for w in DEFAULT_KEYFRAMES.windows(2) {
            assert!(w[0].elevation_deg < w[1].elevation_deg);
        }
        for k in DEFAULT_KEYFRAMES {
            assert!(k.temperature_k.is_finite() && k.ev.is_finite());
            assert!(k.contrast > 0.0 && k.saturation >= 0.0);
        }
    }

    #[test]
    fn exact_keyframe_lookup() {
        let s = TodGradeSettings::default();
        assert!((s.evaluate(30.0).temperature_k - 6200.0).abs() < 1e-3);
        assert!((s.evaluate(30.0).ev - 0.0).abs() < 1e-6);
        assert!((s.evaluate(-6.0).temperature_k - 2600.0).abs() < 1e-3);
    }

    #[test]
    fn interpolation_between_keyframes_is_monotonic() {
        let s = TodGradeSettings::default();
        let mut last = f32::NEG_INFINITY;
        let mut t = -30.0;
        while t <= 40.0 {
            let temp = s.evaluate(t).temperature_k;
            assert!(temp >= last);
            last = temp;
            t += 0.5;
        }
        let mid = s.evaluate(0.0).temperature_k;
        assert!(mid > 2600.0 && mid < 4800.0);
    }

    #[test]
    fn elevation_out_of_range_clamps_to_endpoints() {
        let s = TodGradeSettings::default();
        assert_eq!(
            s.evaluate(-1000.0).temperature_k,
            DEFAULT_KEYFRAMES[0].temperature_k
        );
        assert_eq!(
            s.evaluate(1000.0).temperature_k,
            DEFAULT_KEYFRAMES[4].temperature_k
        );
        assert!(s.evaluate(f32::NAN).temperature_k.is_finite());
    }

    #[test]
    fn state_refresh_enabled_uses_interpolation() {
        let s = TodGradeSettings::default();
        let mut st = TodGradeState::default();
        st.refresh(&s, 30.0);
        assert!((st.output.temperature_k - 6200.0).abs() < 1e-3);
        assert!(!st.output.is_neutral());
        let e = st.output.to_effective();
        assert!((e.temperature_k - 300.0).abs() < 1e-3);
        assert!((e.contrast - 1.06).abs() < 1e-4);
    }

    #[test]
    fn default_output_is_d65_neutral_and_converts_to_zero_offset() {
        let out = TodGradeOutput::default();
        assert!((out.temperature_k - REFERENCE_WHITE_KELVIN).abs() < 1e-6);
        assert!(out.is_neutral());
        assert!(out.to_effective().temperature_k.abs() < 1e-6);

        let s = TodGradeSettings::default();
        assert!((s.evaluate(90.0).to_effective().temperature_k - (-500.0)).abs() < 1e-3);
        assert!((s.evaluate(-6.0).to_effective().temperature_k - 3900.0).abs() < 1e-3);
    }
}
