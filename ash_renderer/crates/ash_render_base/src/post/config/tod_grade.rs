//! 仰角预配置校色（TOD）：按太阳高度角在 5 条关键帧之间插值色温/曝光/对比/饱和。
//!
//! 量纲契约：`TodKeyframe.temperature_k` 与 `TodGradeOutput.temperature_k` 均为**绝对开尔文 K**
//! （D65 中性基准 = `6500K`），经唯一换算口 [`TodGradeOutput::to_effective`] 转为相对偏移量。

use bevy::math::ops;
use bevy::prelude::Resource;

use super::auto_wb::REFERENCE_WHITE_KELVIN;
use super::color_grading::EffectiveGrading;

/// 室内外昼夜校色权重映射下限：相机上半球天空开放度低于该值（64 射线最多 2 条从细门缝逸出）
/// 判定为全密闭室内，权重收至 0（回到 D65 中性白平衡，不受室外太阳高度强偏色）。
pub const TOD_INDOOR_SKY_LOW: f32 = 0.035;
/// 室内外昼夜校色权重映射上限：天空开放度达到该值（约 6/64 及以上，涵盖半室内中庭天井与露天街区）时
/// 权重升至 1，100% 保留原有室外昼夜氛围。
pub const TOD_INDOOR_SKY_HIGH: f32 = 0.09;
/// 进出室内门洞时室外权重的指数低通平滑速率（1/s），抑制色温突变闪跳。
pub const TOD_OUTDOOR_SMOOTH_RATE: f32 = 2.5;
/// 流式几何刚到齐后等待 GI 64 射线天空开放度探针完成异步回读的稳态帧数（对齐双帧飞行延迟）。
pub const TOD_STREAM_SETTLE_FRAMES: u8 = 2;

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

    /// 按室外权重 `weight ∈ [0, 1]` 向 D65 中性 `(6500K, 0EV, 1.0, 1.0)` 线性衰减：
    /// `weight = 1` 原样返回，`weight = 0` 返回完全中性。
    #[must_use]
    pub fn blend_toward_neutral(self, weight: f32) -> Self {
        let w = if weight.is_finite() {
            weight.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let neutral = Self::default();
        Self {
            temperature_k: neutral.temperature_k + (self.temperature_k - neutral.temperature_k) * w,
            ev: neutral.ev + (self.ev - neutral.ev) * w,
            contrast: neutral.contrast + (self.contrast - neutral.contrast) * w,
            saturation: neutral.saturation + (self.saturation - neutral.saturation) * w,
        }
    }
}

/// 将相机上半球纯几何天空开放度（0..1）经平滑三次曲线映射为目标室外权重（0..1）。
#[must_use]
pub fn sky_openness_to_outdoor_target(sky_openness: f32) -> f32 {
    if !sky_openness.is_finite() {
        return 1.0;
    }
    let span = (TOD_INDOOR_SKY_HIGH - TOD_INDOOR_SKY_LOW).max(1e-6);
    let t = ((sky_openness - TOD_INDOOR_SKY_LOW) / span).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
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
#[derive(Debug, Clone, Resource)]
pub struct TodGradeState {
    /// 本帧插值结果（`enabled=false` 时为 D65 中性；封闭室内按 `outdoor_factor` 平滑回中性）。
    pub output: TodGradeOutput,
    /// 本帧仰角（度，调试/BRP 读数）。
    pub elevation_deg: f32,
    /// 当前平滑后的室外可见权重（`0` = 封闭无窗室内回中性，`1` = 露天全额生效）。
    pub outdoor_factor: f32,
    /// 是否已完成首帧天空开放度观测（首帧直接吸附，避免启动瞬间暖色闪烁）。
    pub outdoor_primed: bool,
    /// 流式几何刚就绪后已等待的天空探针回读稳态帧数。
    pub sky_probe_settle_frames: u8,
}

impl Default for TodGradeState {
    fn default() -> Self {
        Self {
            output: TodGradeOutput::default(),
            elevation_deg: 0.0,
            outdoor_factor: 1.0,
            outdoor_primed: false,
            sky_probe_settle_frames: 0,
        }
    }
}

impl TodGradeState {
    /// 场景卸载后复位室内外天空开放度平滑状态，令新场景首帧直接吸附目标权重。
    pub fn reset_outdoor(&mut self) {
        self.outdoor_factor = 1.0;
        self.outdoor_primed = false;
        self.sky_probe_settle_frames = 0;
    }

    /// 由设置 + 仰角重算（沿用当前 `outdoor_factor`，`enabled=false` → D65 中性）。
    pub fn refresh(&mut self, settings: &TodGradeSettings, elevation_deg: f32) {
        self.elevation_deg = elevation_deg;
        self.output = if settings.enabled {
            settings
                .evaluate(elevation_deg)
                .blend_toward_neutral(self.outdoor_factor)
        } else {
            TodGradeOutput::default()
        };
    }

    /// 结合相机天空开放度观测与帧间隔 `dt_secs` 平滑更新室外权重，再重算本帧 TOD 输出。
    ///
    /// - `sky_openness = Some(v)`：首帧直接吸附目标权重，后续按指数低通平滑防门洞闪跳；
    /// - `sky_openness = None`：保持当前权重不变（兼容静态收敛跳过帧或无 RT 兜底场景）。
    pub fn refresh_with_outdoor(
        &mut self,
        settings: &TodGradeSettings,
        elevation_deg: f32,
        sky_openness: Option<f32>,
        dt_secs: f32,
    ) {
        if let Some(openness) = sky_openness {
            let target = sky_openness_to_outdoor_target(openness);
            if !self.outdoor_primed {
                self.outdoor_factor = target;
                self.outdoor_primed = true;
            } else {
                let dt = if dt_secs.is_finite() {
                    dt_secs.clamp(0.0, 0.1)
                } else {
                    0.0
                };
                let alpha = (1.0 - ops::exp(-TOD_OUTDOOR_SMOOTH_RATE * dt)).clamp(0.0, 1.0);
                self.outdoor_factor += (target - self.outdoor_factor) * alpha;
                if (self.outdoor_factor - target).abs() < 1e-4 {
                    self.outdoor_factor = target;
                }
            }
        }
        self.refresh(settings, elevation_deg);
    }

    /// 流式感知版室外权重更新：在流式几何尚未到齐期间暂不锁定 `outdoor_primed`，
    /// 防止封闭室内屋顶未齐前被误判为 `outdoor_factor = 1.0`；紧凑室内盒场景先行保持中性 `0.0`，
    /// 待几何到齐并经过 [`TOD_STREAM_SETTLE_FRAMES`] 帧异步回读后再一次吸附真实探针值。
    pub fn refresh_for_streaming_state(
        &mut self,
        settings: &TodGradeSettings,
        elevation_deg: f32,
        sky_openness: Option<f32>,
        dt_secs: f32,
        geometry_incomplete: bool,
        compact_indoor_hint: bool,
    ) {
        if geometry_incomplete {
            self.sky_probe_settle_frames = 0;
            if !self.outdoor_primed {
                self.outdoor_factor = if compact_indoor_hint { 0.0 } else { 1.0 };
            }
            self.refresh(settings, elevation_deg);
            return;
        }
        if !self.outdoor_primed && self.sky_probe_settle_frames < TOD_STREAM_SETTLE_FRAMES {
            self.sky_probe_settle_frames = self.sky_probe_settle_frames.saturating_add(1);
            self.refresh(settings, elevation_deg);
            return;
        }
        self.refresh_with_outdoor(settings, elevation_deg, sky_openness, dt_secs);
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

    #[test]
    fn sky_openness_maps_indoor_to_zero_and_outdoor_to_one() {
        assert_eq!(sky_openness_to_outdoor_target(0.0), 0.0);
        assert_eq!(sky_openness_to_outdoor_target(TOD_INDOOR_SKY_LOW), 0.0);
        assert_eq!(sky_openness_to_outdoor_target(TOD_INDOOR_SKY_HIGH), 1.0);
        assert_eq!(sky_openness_to_outdoor_target(1.0), 1.0);
        let mid = sky_openness_to_outdoor_target(0.5 * (TOD_INDOOR_SKY_LOW + TOD_INDOOR_SKY_HIGH));
        assert!((mid - 0.5).abs() < 1e-5);
        assert_eq!(sky_openness_to_outdoor_target(f32::NAN), 1.0);
        assert_eq!(sky_openness_to_outdoor_target(f32::INFINITY), 1.0);
    }

    #[test]
    fn enclosed_indoor_stays_d65_neutral_across_all_sun_elevations() {
        let s = TodGradeSettings::default();
        let mut indoor = TodGradeState::default();
        let mut outdoor = TodGradeState::default();
        for elev in [-90.0_f32, -15.0, -6.0, 0.0, 6.0, 30.0, 60.0, 90.0] {
            indoor.refresh_with_outdoor(&s, elev, Some(0.0), 1.0 / 60.0);
            assert!(
                indoor.output.is_neutral(),
                "封闭室内在仰角 {elev}° 应保持 D65 中性，实际 {:?}",
                indoor.output
            );
            assert_eq!(indoor.outdoor_factor, 0.0);

            outdoor.refresh_with_outdoor(&s, elev, Some(0.6), 1.0 / 60.0);
            assert_eq!(outdoor.outdoor_factor, 1.0);
            assert_eq!(outdoor.output, s.evaluate(elev));
        }
    }

    #[test]
    fn doorway_transition_smooths_without_step_flicker_and_holds_on_none() {
        let s = TodGradeSettings::default();
        let mut st = TodGradeState::default();
        // 首帧在露天立即吸附 1.0（负仰角保持 1600K/+1.5EV 室外氛围）
        st.refresh_with_outdoor(&s, -15.0, Some(0.8), 1.0 / 60.0);
        assert_eq!(st.outdoor_factor, 1.0);
        assert!(st.output.temperature_k < 2600.0);

        // 走入封闭室内：单帧变化平滑有界，不发生色温一步跳变
        let mut prev_factor = st.outdoor_factor;
        let mut prev_temp = st.output.temperature_k;
        for _ in 0..10 {
            st.refresh_with_outdoor(&s, -15.0, Some(0.0), 1.0 / 60.0);
            let step = prev_factor - st.outdoor_factor;
            assert!(step > 0.0 && step < 0.06, "单帧权重跳变过大: {step}");
            assert!(st.output.temperature_k > prev_temp);
            prev_factor = st.outdoor_factor;
            prev_temp = st.output.temperature_k;
        }

        // 静态收敛帧无新探针（None）时保持当前权重，不回弹到 1.0
        let held = st.outdoor_factor;
        st.refresh_with_outdoor(&s, -15.0, None, 1.0 / 60.0);
        assert_eq!(st.outdoor_factor, held);

        // 持续约 3.5 秒后完全收敛到 0.0（D65 中性）
        for _ in 0..220 {
            st.refresh_with_outdoor(&s, -15.0, Some(0.0), 1.0 / 60.0);
        }
        assert_eq!(st.outdoor_factor, 0.0);
        assert!(st.output.is_neutral());
    }

    #[test]
    fn streaming_compact_indoor_holds_zero_until_geometry_and_probe_settle() {
        let s = TodGradeSettings::default();
        let mut st = TodGradeState::default();

        // 屋顶尚未到齐期间即使探针误报 1.0，紧凑室内场景仍应稳定保持 0.0 且不提前 primed
        for _ in 0..5 {
            st.refresh_for_streaming_state(&s, 27.0, Some(1.0), 1.0 / 60.0, true, true);
            assert_eq!(st.outdoor_factor, 0.0);
            assert!(!st.outdoor_primed);
            assert!(st.output.is_neutral());
        }

        // 几何刚到齐后先等 2 帧异步回读稳态期（旧帧探针仍可能报 1.0，不应被吸附）
        for _ in 0..TOD_STREAM_SETTLE_FRAMES {
            st.refresh_for_streaming_state(&s, 27.0, Some(1.0), 1.0 / 60.0, false, true);
            assert_eq!(st.outdoor_factor, 0.0);
            assert!(!st.outdoor_primed);
        }

        // 稳态帧满后吸收真实探针（封闭室内 0.0）并正式锁定 outdoor_primed
        st.refresh_for_streaming_state(&s, 27.0, Some(0.0), 1.0 / 60.0, false, true);
        assert_eq!(st.outdoor_factor, 0.0);
        assert!(st.outdoor_primed);
        assert!(st.output.is_neutral());

        // 半室内天井（如 Sponza）在稳态帧满后读到真实天空开放度 0.35 应一步吸附至 1.0
        let mut atrium = TodGradeState::default();
        atrium.refresh_for_streaming_state(&s, 27.0, Some(1.0), 1.0 / 60.0, true, true);
        assert_eq!(atrium.outdoor_factor, 0.0);
        for _ in 0..TOD_STREAM_SETTLE_FRAMES {
            atrium.refresh_for_streaming_state(&s, 27.0, Some(1.0), 1.0 / 60.0, false, true);
        }
        atrium.refresh_for_streaming_state(&s, 27.0, Some(0.35), 1.0 / 60.0, false, true);
        assert_eq!(atrium.outdoor_factor, 1.0);
        assert!(atrium.outdoor_primed);
    }
}
