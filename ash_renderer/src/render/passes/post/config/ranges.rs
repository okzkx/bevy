//! 后处理全链参数范围唯一真源（[`POST_PARAM_RANGES`]）：
//! 供 `passes/post/port/` 原子校验与 `overlay` 后处理/颜色页滑杆共读，杜绝双份硬编码漂移。

use std::ops::RangeInclusive;

/// 后处理全链参数合法域与 UI 常用滑杆区间。
pub struct PostParamRanges {
    // ---- Bloom / Tonemap ----
    /// Bloom 叠加强度 UI 滑杆区间（BRP 允许任意有限非负值）。
    pub bloom_strength_ui: RangeInclusive<f32>,
    /// ACES 亮度增益 UI 滑杆区间（BRP 允许任意正有限值）。
    pub bloom_gain_ui: RangeInclusive<f32>,
    /// Tonemap 曲线混合强度合法域与 UI 区间（`0..=1`）。
    pub tonemap_strength: RangeInclusive<f32>,

    // ---- Exposure ----
    /// 目标中灰 UI 滑杆区间（BRP 允许任意正有限值）。
    pub exposure_key_ui: RangeInclusive<f32>,
    /// 最小曝光倍数 UI 滑杆区间（BRP 要求 `> 0` 且 `min_scale <= max_scale`）。
    pub exposure_min_scale_ui: RangeInclusive<f32>,
    /// 最大曝光倍数 UI 滑杆区间（BRP 要求 `> 0` 且 `min_scale <= max_scale`）。
    pub exposure_max_scale_ui: RangeInclusive<f32>,
    /// 提亮/压暗适应速率 UI 滑杆区间（1/s，BRP 允许任意非负有限值）。
    pub exposure_rate_ui: RangeInclusive<f32>,

    // ---- Color Grading（手动）----
    /// 校色总强度合法域与 UI 区间（`0..=1`）。
    pub grading_strength: RangeInclusive<f32>,
    /// 手动色温偏移合法域/UI 区间（K，相对 D65 6500K，正暖负冷）。
    pub manual_temperature_k_ui: RangeInclusive<f32>,
    /// 绿-品红色调合法域与 UI 区间。
    pub tint: RangeInclusive<f32>,
    /// 对比度 UI 滑杆区间（BRP 要求正有限值）。
    pub contrast_ui: RangeInclusive<f32>,
    /// 对比支点 UI 滑杆区间（BRP 要求落在 `(0, 1)`）。
    pub contrast_pivot_ui: RangeInclusive<f32>,
    /// 饱和度 UI 滑杆区间（BRP 要求非负有限值）。
    pub saturation_ui: RangeInclusive<f32>,
    /// 曝光偏移 EV UI 滑杆区间。
    pub ev_offset_ui: RangeInclusive<f32>,
    /// Lift 单通道 UI 滑杆区间。
    pub lift_ui: RangeInclusive<f32>,
    /// Gamma 单通道 UI 滑杆区间（BRP 要求正有限值）。
    pub gamma_ui: RangeInclusive<f32>,
    /// Gain 单通道 UI 滑杆区间（BRP 要求非负有限值）。
    pub gain_ui: RangeInclusive<f32>,

    // ---- Auto White Balance ----
    /// 自动白平衡强度合法域与 UI 区间（`0..=1`）。
    pub auto_wb_strength: RangeInclusive<f32>,
    /// 自动白平衡单通道限幅 UI 滑杆区间（BRP 要求 `[0, 0.9]`）。
    pub auto_wb_limit_ui: RangeInclusive<f32>,
    /// 自动白平衡限幅 BRP 合法域。
    pub auto_wb_limit_valid: RangeInclusive<f32>,
    /// 自动白平衡时域速率 UI 滑杆区间（1/s，BRP 允许任意非负有限值）。
    pub auto_wb_rate_ui: RangeInclusive<f32>,
    /// 自动白平衡氛围门控低/高仰角 UI 滑杆区间（度，要求 `low <= high`）。
    pub auto_wb_mood_low_ui: RangeInclusive<f32>,
    pub auto_wb_mood_high_ui: RangeInclusive<f32>,

    // ---- TOD 关键帧 ----
    /// 太阳仰角物理区间（度，`-90..=90`）。
    pub tod_elevation_deg: RangeInclusive<f32>,
    /// TOD 关键帧绝对色温区间（K，绝对开尔文，D65 = 6500K，覆盖全部默认关键帧 1600K..7000K）。
    pub tod_temperature_k: RangeInclusive<f32>,
    /// TOD 关键帧曝光偏移 EV 区间。
    pub tod_ev_ui: RangeInclusive<f32>,
    /// TOD 关键帧对比度区间。
    pub tod_contrast_ui: RangeInclusive<f32>,
    /// TOD 关键帧饱和度区间。
    pub tod_saturation_ui: RangeInclusive<f32>,
}

/// 后处理全链参数范围唯一常量表。
pub const POST_PARAM_RANGES: PostParamRanges = PostParamRanges {
    bloom_strength_ui: 0.0..=0.25,
    bloom_gain_ui: 0.5..=16.0,
    tonemap_strength: 0.0..=1.0,

    exposure_key_ui: 0.002..=0.5,
    exposure_min_scale_ui: 0.01..=2.0,
    exposure_max_scale_ui: 0.5..=16.0,
    exposure_rate_ui: 0.05..=10.0,

    grading_strength: 0.0..=1.0,
    manual_temperature_k_ui: -2000.0..=2000.0,
    tint: -1.0..=1.0,
    contrast_ui: 0.5..=2.0,
    contrast_pivot_ui: 0.2..=0.8,
    saturation_ui: 0.0..=2.0,
    ev_offset_ui: -4.0..=4.0,
    lift_ui: -0.2..=0.2,
    gamma_ui: 0.5..=2.5,
    gain_ui: 0.5..=2.5,

    auto_wb_strength: 0.0..=1.0,
    auto_wb_limit_ui: 0.0..=0.3,
    auto_wb_limit_valid: 0.0..=0.9,
    auto_wb_rate_ui: 0.05..=8.0,
    auto_wb_mood_low_ui: 0.0..=60.0,
    auto_wb_mood_high_ui: 10.0..=90.0,

    tod_elevation_deg: -90.0..=90.0,
    tod_temperature_k: 1500.0..=15_000.0,
    tod_ev_ui: -4.0..=4.0,
    tod_contrast_ui: 0.5..=2.0,
    tod_saturation_ui: 0.0..=2.0,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::passes::post::config::{
        BloomSettings, ColorGradingSettings, ExposureSettings, DEFAULT_KEYFRAMES,
    };

    #[test]
    fn default_settings_fall_within_post_param_ranges() {
        let r = &POST_PARAM_RANGES;
        let b = BloomSettings::default();
        assert!(r.bloom_strength_ui.contains(&b.strength));
        assert!(r.bloom_gain_ui.contains(&b.gain));
        assert!(r.tonemap_strength.contains(&b.tonemap_strength));

        let e = ExposureSettings::default();
        assert!(r.exposure_key_ui.contains(&e.key));
        assert!(r.exposure_min_scale_ui.contains(&e.min_scale));
        assert!(r.exposure_max_scale_ui.contains(&e.max_scale));
        assert!(r.exposure_rate_ui.contains(&e.rate_brighten));
        assert!(r.exposure_rate_ui.contains(&e.rate_darken));

        let g = ColorGradingSettings::default();
        assert!(r.grading_strength.contains(&g.strength));
        assert!(r.manual_temperature_k_ui.contains(&g.temperature_k));
        assert!(r.tint.contains(&g.tint));
        assert!(r.contrast_ui.contains(&g.contrast));
        assert!(r.contrast_pivot_ui.contains(&g.contrast_pivot));
        assert!(r.saturation_ui.contains(&g.saturation));
        assert!(r.ev_offset_ui.contains(&g.ev_offset));
        assert!(r.auto_wb_strength.contains(&g.auto_wb.strength));
        assert!(r.auto_wb_limit_ui.contains(&g.auto_wb.limit));
        assert!(r.auto_wb_limit_valid.contains(&g.auto_wb.limit));
        assert!(r.auto_wb_rate_ui.contains(&g.auto_wb.rate));

        for kf in DEFAULT_KEYFRAMES {
            assert!(
                r.tod_elevation_deg.contains(&kf.elevation_deg),
                "默认关键帧仰角越界：{}",
                kf.elevation_deg
            );
            assert!(
                r.tod_temperature_k.contains(&kf.temperature_k),
                "默认关键帧绝对色温越界：{}",
                kf.temperature_k
            );
            assert!(r.tod_ev_ui.contains(&kf.ev));
            assert!(r.tod_contrast_ui.contains(&kf.contrast));
            assert!(r.tod_saturation_ui.contains(&kf.saturation));
        }
    }
}
