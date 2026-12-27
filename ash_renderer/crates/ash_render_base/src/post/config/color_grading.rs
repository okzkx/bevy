//! 显示域校色配置、有效四元组解析与 96B UBO 打包。

use bevy::prelude::Resource;

use super::auto_wb::{normalize_luma, wb_gain_from_temperature, AutoWhiteBalanceSettings};
use super::tod_grade::{TodGradeSettings, TodGradeState};

/// 参数 UBO 字节长（8×f32 头 + 4×vec4f，std140 对齐）。
pub const COLOR_GRADING_PARAMS_SIZE: u32 = 96;

/// 校色设置（BRP `color_grading_set` 与面板共写，`PostGpu::prepare` 读取）。
///
/// `temperature_k` 为相对 D65（6500K）的**色温偏移**（正 = 更暖，目标白点 `6500 - temperature_k`）。
#[derive(Debug, Clone, PartialEq, Resource)]
pub struct ColorGradingSettings {
    /// 总开关（默认开；关时 CPU 把参数置为中性，画面逐位不变）。
    pub enabled: bool,
    /// 强度（0…1，默认 1）：`0` 等于关，`1` 全额校色。
    pub strength: f32,
    /// 手动色温偏移（K，正暖负冷；默认 0）。
    pub temperature_k: f32,
    /// 绿-品红偏移（−1…1，正 = 品红；默认 0）。
    pub tint: f32,
    /// 对比（默认 1）。
    pub contrast: f32,
    /// 对比支点（默认 0.5）。
    pub contrast_pivot: f32,
    /// 饱和（默认 1）。
    pub saturation: f32,
    /// 手动模式下的曝光偏移 EV（TOD 关时生效；默认 0）。
    pub ev_offset: f32,
    /// Lift（默认 0）。
    pub lift: [f32; 3],
    /// Gamma（默认 1）。
    pub gamma: [f32; 3],
    /// Gain（默认 1）。
    pub gain: [f32; 3],
    /// 自动白平衡。
    pub auto_wb: AutoWhiteBalanceSettings,
    /// 仰角预配置关键帧。
    pub tod: TodGradeSettings,
}

impl Default for ColorGradingSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            strength: 1.0,
            temperature_k: 0.0,
            tint: 0.0,
            contrast: 1.0,
            contrast_pivot: 0.5,
            saturation: 1.0,
            ev_offset: 0.0,
            lift: [0.0; 3],
            gamma: [1.0; 3],
            gain: [1.0; 3],
            auto_wb: AutoWhiteBalanceSettings::default(),
            tod: TodGradeSettings::default(),
        }
    }
}

impl ColorGradingSettings {
    /// 面板手调接管：用户拖动色温/对比/饱和/EV 任一项时关闭 TOD。
    pub fn take_manual_control(&mut self) -> bool {
        if self.tod.enabled {
            self.tod.enabled = false;
            true
        } else {
            false
        }
    }

    /// 校色参数是否全中性（含 EV 与自动白平衡增益）：中性时 shader 整段旁路。
    #[must_use]
    pub fn is_neutral(&self, effective: &EffectiveGrading, auto_wb_gain: [f32; 3]) -> bool {
        let auto_wb_neutral = auto_wb_gain.iter().all(|&g| (g - 1.0).abs() < 1e-5);
        self.strength <= 0.0
            || (effective.ev_abs() < 1e-6
                && effective.temperature_k.abs() < 1e-3
                && self.tint.abs() < 1e-6
                && (effective.contrast - 1.0).abs() < 1e-6
                && (effective.saturation - 1.0).abs() < 1e-6
                && self.lift == [0.0; 3]
                && self.gamma == [1.0; 3]
                && self.gain == [1.0; 3]
                && auto_wb_neutral)
    }
}

/// 本帧真正生效的四元组（TOD 或手调解析后的结果）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectiveGrading {
    /// 色温偏移 K（正暖）。
    pub temperature_k: f32,
    /// 曝光偏移 EV（乘在曝光倍数上）。
    pub ev: f32,
    pub contrast: f32,
    pub saturation: f32,
}

impl EffectiveGrading {
    #[must_use]
    pub fn ev_abs(self) -> f32 {
        self.ev.abs()
    }
}

/// 解析本帧四元组：TOD 开时取关键帧插值并经唯一换算口转为偏置，否则取手调字段。
#[must_use]
pub fn resolve_effective(settings: &ColorGradingSettings, tod: &TodGradeState) -> EffectiveGrading {
    if settings.tod.enabled {
        tod.output.to_effective()
    } else {
        EffectiveGrading {
            temperature_k: settings.temperature_k,
            ev: settings.ev_offset,
            contrast: settings.contrast,
            saturation: settings.saturation,
        }
    }
}

/// UBO 的 CPU 镜像（96B）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorGradingParamsData {
    pub active: f32,
    pub strength: f32,
    pub contrast: f32,
    pub pivot: f32,
    pub saturation: f32,
    pub ev_log2: f32,
    pub lgg_active: f32,
    pub pad: f32,
    pub lift: [f32; 4],
    pub gamma: [f32; 4],
    pub gain: [f32; 4],
    pub wb_gain: [f32; 4],
}

impl Default for ColorGradingParamsData {
    fn default() -> Self {
        Self {
            active: 0.0,
            strength: 0.0,
            contrast: 1.0,
            pivot: 0.5,
            saturation: 1.0,
            ev_log2: 0.0,
            lgg_active: 0.0,
            pad: 0.0,
            lift: [0.0; 4],
            gamma: [1.0; 4],
            gain: [1.0; 4],
            wb_gain: [1.0; 4],
        }
    }
}

/// 打包装箱：字段序即 WGSL 结构体序（`shaders/post/present_tonemap.wgsl` 中的 `ColorGradingParams`）。
#[must_use]
pub fn pack_color_grading_params(
    p: &ColorGradingParamsData,
) -> [u8; COLOR_GRADING_PARAMS_SIZE as usize] {
    let mut out = [0u8; COLOR_GRADING_PARAMS_SIZE as usize];
    let floats = [
        p.active,
        p.strength,
        p.contrast,
        p.pivot,
        p.saturation,
        p.ev_log2,
        p.lgg_active,
        p.pad,
    ];
    for (i, v) in floats.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    for (group, vec) in [p.lift, p.gamma, p.gain, p.wb_gain].iter().enumerate() {
        let base = 32 + group * 16;
        for (i, v) in vec.iter().enumerate() {
            out[base + i * 4..base + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
    out
}

/// 由设置解析出本帧 UBO 内容（含自动白平衡增益的合成）。
#[must_use]
pub fn build_params(
    settings: &ColorGradingSettings,
    effective: &EffectiveGrading,
    auto_wb_gain: [f32; 3],
) -> ColorGradingParamsData {
    let mut wb = wb_gain_from_temperature(effective.temperature_k, settings.tint);
    for i in 0..3 {
        wb[i] *= auto_wb_gain[i];
    }
    normalize_luma(&mut wb);
    let lgg_active =
        settings.lift != [0.0; 3] || settings.gamma != [1.0; 3] || settings.gain != [1.0; 3];
    let neutral = settings.is_neutral(effective, auto_wb_gain);
    let active = if settings.enabled && !neutral {
        1.0
    } else {
        0.0
    };
    let strength = settings.strength.clamp(0.0, 1.0);
    ColorGradingParamsData {
        active,
        strength,
        contrast: effective.contrast,
        pivot: settings.contrast_pivot,
        saturation: effective.saturation,
        // 按 strength 等比缩放曝光偏移，确保 strength=0 时与 active=0 连续平滑归零。
        ev_log2: effective.ev * strength,
        lgg_active: if lgg_active { 1.0 } else { 0.0 },
        pad: 0.0,
        lift: [settings.lift[0], settings.lift[1], settings.lift[2], 0.0],
        gamma: [settings.gamma[0], settings.gamma[1], settings.gamma[2], 1.0],
        gain: [settings.gain[0], settings.gain[1], settings.gain[2], 1.0],
        wb_gain: [wb[0], wb[1], wb[2], 1.0],
    }
}

#[cfg(test)]
mod tests {
    use super::super::auto_wb::{LUMA_W, REFERENCE_WHITE_KELVIN};
    use super::*;
    use bevy::math::ops;

    fn srgb_encode(linear: f32) -> f32 {
        if linear <= 0.003_130_8 {
            linear * 12.92
        } else {
            1.055 * ops::powf(linear, 1.0 / 2.4) - 0.055
        }
    }

    fn srgb_decode(encoded: f32) -> f32 {
        if encoded <= 0.040_45 {
            encoded / 12.92
        } else {
            ops::powf((encoded + 0.055) / 1.055, 2.4)
        }
    }

    fn contrast_scurve_channel(x_in: f32, pivot: f32, contrast: f32) -> f32 {
        let x = x_in.clamp(0.0, 1.0);
        if x <= 0.0 || x >= 1.0 {
            return x;
        }
        let p = pivot.clamp(1e-4, 1.0 - 1e-4);
        let k = contrast.max(1e-4);
        if x <= p {
            p * ops::powf(x / p, k)
        } else {
            1.0 - (1.0 - p) * ops::powf((1.0 - x) / (1.0 - p), k)
        }
    }

    fn grade_display(px: [f32; 3], p: &ColorGradingParamsData) -> [f32; 3] {
        if p.active <= 0.5 {
            return px;
        }
        // 与 present_tonemap.wgsl 同步：白平衡在线性域施加，再进显示域 sRGB 做对比/饱和/LGG。
        let s = p.strength.clamp(0.0, 1.0);
        let linear_wb = [
            (px[0] * (1.0 + (p.wb_gain[0] - 1.0) * s)).clamp(0.0, 1.0),
            (px[1] * (1.0 + (p.wb_gain[1] - 1.0) * s)).clamp(0.0, 1.0),
            (px[2] * (1.0 + (p.wb_gain[2] - 1.0) * s)).clamp(0.0, 1.0),
        ];
        let mut c = [
            srgb_encode(linear_wb[0]),
            srgb_encode(linear_wb[1]),
            srgb_encode(linear_wb[2]),
        ];
        if (p.contrast - 1.0).abs() > 1e-6 {
            for v in &mut c {
                *v = contrast_scurve_channel(*v, p.pivot, p.contrast);
            }
        }
        if (p.saturation - 1.0).abs() > 1e-6 {
            let y = c[0] * LUMA_W[0] + c[1] * LUMA_W[1] + c[2] * LUMA_W[2];
            for v in &mut c {
                *v = y + (*v - y) * p.saturation;
            }
        }
        if p.lgg_active > 0.5 {
            for (((v, &gamma), &gain), &lift) in c
                .iter_mut()
                .zip(p.gamma.iter())
                .zip(p.gain.iter())
                .zip(p.lift.iter())
            {
                *v = ops::powf((*v * gain + lift).max(0.0), 1.0 / gamma.max(1e-4));
            }
        }
        for v in &mut c {
            *v = v.clamp(0.0, 1.0);
        }
        let graded = [srgb_decode(c[0]), srgb_decode(c[1]), srgb_decode(c[2])];
        if s >= 1.0 {
            return graded;
        }
        [
            (linear_wb[0] + (graded[0] - linear_wb[0]) * s).clamp(0.0, 1.0),
            (linear_wb[1] + (graded[1] - linear_wb[1]) * s).clamp(0.0, 1.0),
            (linear_wb[2] + (graded[2] - linear_wb[2]) * s).clamp(0.0, 1.0),
        ]
    }

    fn apply_ev(exposure_scale: f32, ev: f32) -> f32 {
        exposure_scale * ops::exp(ev * std::f32::consts::LN_2)
    }

    fn params() -> ColorGradingParamsData {
        ColorGradingParamsData {
            strength: 1.0,
            ..ColorGradingParamsData::default()
        }
    }

    #[test]
    fn defaults_enable_all_three() {
        let s = ColorGradingSettings::default();
        assert!(s.enabled && s.tod.enabled && s.auto_wb.enabled);
    }

    #[test]
    fn manual_neutral_and_auto_wb_bypass_semantics() {
        let mut s = ColorGradingSettings {
            tod: TodGradeSettings {
                enabled: false,
                ..ColorGradingSettings::default().tod
            },
            ..ColorGradingSettings::default()
        };
        let e = resolve_effective(&s, &TodGradeState::default());
        assert!(s.is_neutral(&e, [1.0; 3]));
        let p = build_params(&s, &e, [1.0; 3]);
        assert_eq!(p.active, 0.0);
        assert_eq!(grade_display([0.1, 0.5, 0.9], &p), [0.1, 0.5, 0.9]);

        let auto_wb = [1.15, 1.0, 0.85];
        assert!(!s.is_neutral(&e, auto_wb));
        let p_wb = build_params(&s, &e, auto_wb);
        assert_eq!(p_wb.active, 1.0);
        let out = grade_display([0.5, 0.5, 0.5], &p_wb);
        assert!(out[0] > out[2]);

        s.strength = 0.0;
        assert!(s.is_neutral(&e, auto_wb));
    }

    #[test]
    fn pack_layout_is_96_bytes_and_field_order() {
        let p = ColorGradingParamsData {
            active: 1.0,
            strength: 0.75,
            contrast: 1.1,
            pivot: 0.45,
            saturation: 1.2,
            ev_log2: 0.3,
            lgg_active: 1.0,
            pad: 0.0,
            lift: [0.01, 0.02, 0.03, 0.0],
            gamma: [1.1, 1.2, 1.3, 1.0],
            gain: [0.9, 1.0, 1.1, 1.0],
            wb_gain: [1.02, 1.0, 0.98, 1.0],
        };
        let bytes = pack_color_grading_params(&p);
        assert_eq!(bytes.len(), 96);
        let f = |i: usize| f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!(f(0), 1.0);
        assert_eq!(f(5), 0.3);
        assert_eq!(f(8), 0.01);
        assert_eq!(f(12), 1.1);
        assert_eq!(f(16), 0.9);
        assert_eq!(f(20), 1.02);
    }

    #[test]
    fn white_balance_contrast_saturation_lgg_and_presets() {
        assert_eq!(apply_ev(1.0, 0.0), 1.0);
        assert!(apply_ev(1.0, 0.5) > apply_ev(1.0, 0.4));

        let warm = wb_gain_from_temperature(600.0, 0.0);
        let cool = wb_gain_from_temperature(-800.0, 0.0);
        assert!(warm[0] > warm[2] && cool[2] > cool[0]);
        assert!(
            wb_gain_from_temperature(0.0, 0.5)[1] < wb_gain_from_temperature(0.0, -0.5)[1]
        );

        let mut p = params();
        p.active = 1.0;
        p.contrast = 1.5;
        let mid = grade_display([srgb_decode(0.5); 3], &p)[0];
        assert!((srgb_encode(mid) - 0.5).abs() < 1e-4);

        // 保端点 S 曲线：contrast > 1 时暗部严格非零（不截死黑），且全程单调递增、高白平衡增益无 NaN
        p.contrast = 1.06;
        let dark_in = srgb_decode(0.02);
        let dark_out = srgb_encode(grade_display([dark_in; 3], &p)[0]);
        assert!(dark_out > 0.01 && dark_out < 0.02);
        let mut prev = -1.0_f32;
        for step in 0..=20 {
            let s = step as f32 / 20.0;
            let y = srgb_encode(grade_display([srgb_decode(s); 3], &p)[0]);
            assert!(y.is_finite() && y >= prev);
            prev = y;
        }
        p.wb_gain = [1.3, 1.0, 0.7, 1.0];
        for v in grade_display([0.99, 0.5, 0.0], &p) {
            assert!(v.is_finite() && (0.0..=1.0).contains(&v));
        }
        p.wb_gain = [1.0; 4];

        p.contrast = 1.0;
        p.saturation = 2.0;
        for v in grade_display([0.5, 0.5, 0.5], &p) {
            assert!((v - 0.5).abs() < 2e-6);
        }

        p.saturation = 1.0;
        p.lgg_active = 1.0;
        p.gain = [1.2, 1.2, 1.2, 1.0];
        assert!(grade_display([0.2, 0.4, 0.6], &p)[0] > 0.2);
    }

    #[test]
    fn tod_override_and_manual_takeover() {
        let mut s = ColorGradingSettings {
            temperature_k: -100.0,
            ev_offset: -0.2,
            ..ColorGradingSettings::default()
        };
        s.tod.enabled = true;
        assert!(resolve_effective(&s, &TodGradeState::default()).temperature_k.abs() < 1e-6);
        let mut tod = TodGradeState::default();
        tod.output.temperature_k = 5800.0;
        tod.output.ev = 0.25;
        let e = resolve_effective(&s, &tod);
        assert_eq!(e.temperature_k, REFERENCE_WHITE_KELVIN - 5800.0);
        assert!(s.take_manual_control() && !s.tod.enabled);
        assert_eq!(resolve_effective(&s, &tod).temperature_k, -100.0);
    }

    #[test]
    fn ev_log2_scales_continuously_with_strength() {
        let mut s = ColorGradingSettings {
            tod: TodGradeSettings {
                enabled: false,
                ..ColorGradingSettings::default().tod
            },
            ev_offset: 1.0,
            ..ColorGradingSettings::default()
        };
        let e = resolve_effective(&s, &TodGradeState::default());

        s.strength = 0.0;
        let p0 = build_params(&s, &e, [1.0; 3]);
        assert_eq!(p0.active, 0.0);
        assert_eq!(p0.ev_log2, 0.0);

        s.strength = 0.5;
        let p_half = build_params(&s, &e, [1.0; 3]);
        assert_eq!(p_half.active, 1.0);
        assert!((p_half.ev_log2 - 0.5).abs() < 1e-6);

        s.strength = 1.0;
        let p1 = build_params(&s, &e, [1.0; 3]);
        assert!((p1.ev_log2 - 1.0).abs() < 1e-6);
    }
}
