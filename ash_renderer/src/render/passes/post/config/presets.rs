//! 显示域校色内置命名预设表（BRP `grading_presets_list` 与面板下拉共用）。

use super::color_grading::ColorGradingSettings;

/// 命名调色预设：覆盖手调字段并关闭 TOD。
#[derive(Debug, Clone, Copy)]
pub struct GradingPreset {
    pub name: &'static str,
    pub label: &'static str,
    pub temperature_k: f32,
    pub tint: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub lift: [f32; 3],
    pub gamma: [f32; 3],
    pub gain: [f32; 3],
}

/// 内置预设表（顺序稳定，BRP 与面板共用）。
pub const PRESETS: &[GradingPreset] = &[
    GradingPreset {
        name: "neutral",
        label: "中性（关）",
        temperature_k: 0.0,
        tint: 0.0,
        contrast: 1.0,
        saturation: 1.0,
        lift: [0.0; 3],
        gamma: [1.0; 3],
        gain: [1.0; 3],
    },
    GradingPreset {
        name: "filmic",
        label: "胶片",
        temperature_k: 150.0,
        tint: 0.02,
        contrast: 1.12,
        saturation: 1.05,
        lift: [0.012, 0.010, 0.008],
        gamma: [1.02, 1.0, 0.98],
        gain: [1.02, 1.0, 0.98],
    },
    GradingPreset {
        name: "warm-sunset",
        label: "暖阳",
        temperature_k: 600.0,
        tint: 0.03,
        contrast: 1.10,
        saturation: 1.20,
        lift: [0.006, 0.004, 0.002],
        gamma: [1.0; 3],
        gain: [1.04, 1.0, 0.94],
    },
    GradingPreset {
        name: "cool-city",
        label: "冷峻",
        temperature_k: -500.0,
        tint: -0.04,
        contrast: 1.16,
        saturation: 0.94,
        lift: [0.0, 0.004, 0.010],
        gamma: [1.0; 3],
        gain: [0.96, 1.0, 1.06],
    },
    GradingPreset {
        name: "punch",
        label: "高反差",
        temperature_k: 0.0,
        tint: 0.0,
        contrast: 1.22,
        saturation: 1.30,
        lift: [0.0; 3],
        gamma: [1.0; 3],
        gain: [1.0; 3],
    },
];

impl GradingPreset {
    /// 把预设写进设置：打开总开关（`neutral` 关）、关 TOD、覆盖手调字段。
    pub fn apply(self, settings: &mut ColorGradingSettings) {
        let neutral = self.name == "neutral";
        settings.enabled = !neutral;
        settings.strength = 1.0;
        settings.tod.enabled = false;
        settings.temperature_k = self.temperature_k;
        settings.tint = self.tint;
        settings.contrast = self.contrast;
        settings.saturation = self.saturation;
        settings.contrast_pivot = 0.5;
        settings.ev_offset = 0.0;
        settings.lift = self.lift;
        settings.gamma = self.gamma;
        settings.gain = self.gain;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_finite_distinct_and_apply_cleanly() {
        let mut names = std::collections::HashSet::new();
        for p in PRESETS {
            assert!(names.insert(p.name));
            assert!(p.temperature_k.is_finite() && p.tint.is_finite());
            assert!(p.contrast.is_finite() && p.saturation.is_finite());
        }
        let mut s = ColorGradingSettings::default();
        PRESETS
            .iter()
            .find(|p| p.name == "warm-sunset")
            .unwrap()
            .apply(&mut s);
        assert!(s.enabled && (s.temperature_k - 600.0).abs() < 1e-6 && !s.tod.enabled);
        PRESETS
            .iter()
            .find(|p| p.name == "neutral")
            .unwrap()
            .apply(&mut s);
        assert!(!s.enabled);
    }
}
