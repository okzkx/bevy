//! 自动白平衡（AutoWB）：CbCr 测光估计、氛围门控、有界慢速时域平滑与帧级更新。

use bevy::math::ops;
use bevy::prelude::Resource;

use super::color_grading::ColorGradingSettings;
use super::color_scope::ColorScopeSnapshot;

/// Rec.709 亮度权重（与 `shaders/common/core/color_space.wgsl` 同源）。
pub const LUMA_W: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// 色温中性基准（D65 标准白点，单位开尔文）。
pub const REFERENCE_WHITE_KELVIN: f32 = 6500.0;

/// 把 RGB 增益按 Rec.709 亮度归一到 1.0，使色温/白平衡偏移不改变整体曝光。
pub fn normalize_luma(gain: &mut [f32; 3]) {
    let y = gain[0] * LUMA_W[0] + gain[1] * LUMA_W[1] + gain[2] * LUMA_W[2];
    if y > 1e-6 {
        let inv = 1.0 / y;
        gain[0] *= inv;
        gain[1] *= inv;
        gain[2] *= inv;
    }
}

/// 色温偏移（开尔文，正暖负冷）+ 色调（绿←→品红）→ 亮度归一的 RGB 乘数。
#[must_use]
pub fn wb_gain_from_temperature(temp_offset_k: f32, tint: f32) -> [f32; 3] {
    let reference = blackbody_linear_srgb(REFERENCE_WHITE_KELVIN);
    let target_k = (REFERENCE_WHITE_KELVIN - temp_offset_k).clamp(2000.0, 15000.0);
    let white = blackbody_linear_srgb(target_k);
    let mut gains = [
        white[0] / reference[0].max(1e-6),
        white[1] / reference[1].max(1e-6),
        white[2] / reference[2].max(1e-6),
    ];
    let t = tint.clamp(-1.0, 1.0);
    gains[0] *= ops::exp2(0.25 * t);
    gains[1] *= ops::exp2(-0.5 * t);
    gains[2] *= ops::exp2(0.25 * t);
    normalize_luma(&mut gains);
    gains
}

/// Planckian 轨迹（Kim et al. 2002）→ 线性 sRGB。
fn blackbody_linear_srgb(kelvin: f32) -> [f32; 3] {
    let t = kelvin.clamp(1667.0, 25000.0);
    let x = if t <= 4000.0 {
        (-266_123_900.0 / (t * t * t)) - (0.234_358_9e6 / (t * t)) + (877.695_6 / t) + 0.179_91
    } else {
        (-3_025_846_900.0 / (t * t * t)) + (2_107_037.9 / (t * t)) + (222.634_7 / t) + 0.240_39
    };
    let y = if t <= 2222.0 {
        -1.106_381_4 * (x * x * x) - 1.348_110_2 * (x * x) + 2.185_558_3 * x - 0.202_196_8
    } else if t <= 4000.0 {
        -0.954_947_6 * (x * x * x) - 1.374_185_9 * (x * x) + 2.091_37 * x - 0.167_488_7
    } else {
        3.081_758 * (x * x * x) - 5.873_387 * (x * x) + 3.751_13 * x - 0.370_014_8
    };
    let y = y.max(1e-4);
    let big_y = 1.0;
    let big_x = x / y * big_y;
    let big_z = (1.0 - x - y) / y * big_y;
    [
        3.240_454_2 * big_x - 1.537_138_5 * big_y - 0.498_531_4 * big_z,
        -0.969_266 * big_x + 1.876_010_8 * big_y + 0.041_556_0 * big_z,
        0.055_643_4 * big_x - 0.204_025_9 * big_y + 1.057_225_2 * big_z,
    ]
}

/// 自动白平衡设置：温和、有界、慢速，默认开。
#[derive(Debug, Clone, PartialEq)]
pub struct AutoWhiteBalanceSettings {
    /// 开关（默认开；开启时也要求 `ColorGradingSettings.enabled`）。
    pub enabled: bool,
    /// 强度（0…1，默认 0.55）：1 = 按 CbCr 均值把偏色完整拉回 0。
    pub strength: f32,
    /// 单通道增益偏离 1 的硬限幅（默认 0.15，即最多 ±15%）。
    pub limit: f32,
    /// 时域速率（1/s，默认 0.8）：越大跟随越快。
    pub rate: f32,
    /// 氛围门控起点仰角（度，默认 15）：低于它不做校正，避免抹平黄金时刻暖色。
    pub mood_gate_low_deg: f32,
    /// 氛围门控满额仰角（度，默认 45）。
    pub mood_gate_high_deg: f32,
}

impl Default for AutoWhiteBalanceSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            strength: 0.55,
            limit: 0.15,
            rate: 0.8,
            mood_gate_low_deg: 15.0,
            mood_gate_high_deg: 45.0,
        }
    }
}

/// 自动白平衡的时域状态（资源；预设切换或关自动时 `reset`，防止旧增益延迟泄漏）。
#[derive(Debug, Clone, Copy, Resource)]
pub struct AutoWbState {
    /// 当前平滑后的逐通道增益（相对 1）。
    pub gain: [f32; 3],
    /// 是否已有第一帧估计（首帧直接对齐，避免从 1 慢慢爬）。
    pub primed: bool,
    /// 最近一次测光的 Cb 均值（BRP 读数用）。
    pub mean_cb: f32,
    /// 最近一次测光的 Cr 均值。
    pub mean_cr: f32,
}

impl Default for AutoWbState {
    fn default() -> Self {
        Self {
            gain: [1.0; 3],
            primed: false,
            mean_cb: 0.0,
            mean_cr: 0.0,
        }
    }
}

impl AutoWbState {
    /// 复位（切预设/关自动时调用）：下次估计从 1 重新对齐，不残留旧增益。
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// 帧侧一步更新：按太阳仰角与室外天空开放度双门控计算平滑增益，不篡改用户 `ColorScopeSettings`。
    ///
    /// - 总开关或自动开关关闭时直接复位；
    /// - 室内（`outdoor_factor` 趋零）目标增益平滑回归中性 `[1, 1, 1]`，避免把 SCGI 暖色反弹洗灰；
    /// - 室外快照未就绪或 `magic_ok == false` 时保持当前状态不变。
    pub fn update(
        &mut self,
        settings: &ColorGradingSettings,
        snapshot: Option<&ColorScopeSnapshot>,
        elevation_deg: f32,
        outdoor_factor: f32,
        dt_secs: f32,
    ) {
        if !(settings.enabled && settings.auto_wb.enabled) {
            self.reset();
            return;
        }
        let outdoor_gate = indoor_outdoor_gate(outdoor_factor);
        let dt = dt_secs.clamp(1.0 / 240.0, 0.1);
        if outdoor_gate <= 0.0 {
            self.mean_cb = 0.0;
            self.mean_cr = 0.0;
            let _ = smooth_gain(self, [1.0; 3], settings.auto_wb.rate, dt);
            return;
        }
        let Some(snapshot) = snapshot else {
            return;
        };
        if !snapshot.magic_ok() {
            return;
        }
        let Some((mean_cb, mean_cr, _samples)) = estimate_cbcr(snapshot.cbcr()) else {
            return;
        };
        self.mean_cb = mean_cb;
        self.mean_cr = mean_cr;
        let gate = mood_gate(elevation_deg, &settings.auto_wb) * outdoor_gate;
        let target = target_wb_gain(mean_cb, mean_cr, &settings.auto_wb, gate);
        let _ = smooth_gain(self, target, settings.auto_wb.rate, dt);
    }
}

/// 室内外白平衡门控（0…1）：封闭室内归零以保留暖色漫反射色渗，半室外至露天平滑升至 1。
#[must_use]
pub fn indoor_outdoor_gate(outdoor_factor: f32) -> f32 {
    if !outdoor_factor.is_finite() {
        return 1.0;
    }
    let t = ((outdoor_factor - 0.05) / 0.30).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 从 CbCr 直方图（64×64，行 = Cr、列 = Cb，均映射到 0…1）估均值。
///
/// 返回 `(mean_cb, mean_cr, samples)`；样本为 0 时返回 `None`。
#[must_use]
pub fn estimate_cbcr(bins: &[u32]) -> Option<(f32, f32, u64)> {
    if bins.len() < 64 * 64 {
        return None;
    }
    let mut sum_cb = 0.0f64;
    let mut sum_cr = 0.0f64;
    let mut n = 0u64;
    for iy in 0..64 {
        let cr = (iy as f32 + 0.5) / 64.0 - 0.5;
        for ix in 0..64 {
            let count = bins[iy * 64 + ix] as u64;
            if count == 0 {
                continue;
            }
            let cb = (ix as f32 + 0.5) / 64.0 - 0.5;
            sum_cb += f64::from(cb) * count as f64;
            sum_cr += f64::from(cr) * count as f64;
            n += count;
        }
    }
    if n == 0 {
        return None;
    }
    Some(((sum_cb / n as f64) as f32, (sum_cr / n as f64) as f32, n))
}

/// 氛围门控（0…1）：低仰角/夜色不做校正，保住 TOD 的暖冷。
#[must_use]
pub fn mood_gate(elevation_deg: f32, s: &AutoWhiteBalanceSettings) -> f32 {
    let lo = s.mood_gate_low_deg;
    let hi = s.mood_gate_high_deg.max(lo + 1e-3);
    let t = ((elevation_deg - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 由测光均值求目标增益（未平滑、已限幅、已亮度归一）。
#[must_use]
pub fn target_wb_gain(
    mean_cb: f32,
    mean_cr: f32,
    s: &AutoWhiteBalanceSettings,
    gate: f32,
) -> [f32; 3] {
    let k = s.strength.clamp(0.0, 1.0) * gate.clamp(0.0, 1.0);
    // 分母保留正下界，防止极端偏色导致除零或符号翻转。
    let denom_r = (1.0 + 1.5748 * mean_cr).max(0.1);
    let denom_b = (1.0 + 1.8556 * mean_cb).max(0.1);
    let target_r = 1.0 / denom_r;
    let target_b = 1.0 / denom_b;
    let mut gain = [1.0 + (target_r - 1.0) * k, 1.0, 1.0 + (target_b - 1.0) * k];
    for g in &mut gain {
        *g = g.clamp(1.0 - s.limit, 1.0 + s.limit);
    }
    normalize_luma(&mut gain);
    gain
}

/// 时域平滑：`dt` 秒、速率 `rate`（1/s）向目标靠近；`primed` 为假时直接对齐。
#[must_use]
pub fn smooth_gain(state: &mut AutoWbState, target: [f32; 3], rate: f32, dt: f32) -> [f32; 3] {
    if !state.primed {
        state.gain = target;
        state.primed = true;
        return state.gain;
    }
    let a = 1.0 - ops::exp(-rate.max(0.0) * dt.max(0.0));
    for (g, t) in state.gain.iter_mut().zip(target) {
        *g += (t - *g) * a;
    }
    normalize_luma(&mut state.gain);
    state.gain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cbcr_estimate_and_target_bounds() {
        let mut bins = vec![0u32; 64 * 64];
        let ix = (0.7 * 64.0) as usize;
        let iy = (0.4 * 64.0) as usize;
        bins[iy * 64 + ix] = 100;
        let (cb, cr, n) = estimate_cbcr(&bins).expect("有样本");
        assert_eq!(n, 100);
        assert!((cb - 0.2).abs() < 0.02);
        assert!((cr + 0.1).abs() < 0.02);
        assert!(estimate_cbcr(&vec![0u32; 64 * 64]).is_none());

        let s = AutoWhiteBalanceSettings::default();
        let g = target_wb_gain(0.2, 0.0, &s, 1.0);
        assert!(g[2] < 1.0);
        for v in g {
            assert!((v - 1.0).abs() <= s.limit + 1e-6);
        }
        assert_eq!(mood_gate(5.0, &s), 0.0);
        assert!(mood_gate(60.0, &s) > 0.9);
    }

    #[test]
    fn wb_gain_follows_cbcr_definition() {
        let s = AutoWhiteBalanceSettings {
            strength: 1.0,
            limit: 0.30,
            ..AutoWhiteBalanceSettings::default()
        };
        let g = target_wb_gain(0.05, -0.1, &s, 1.0);
        let f = g[1];
        let want_b = 1.0 / (1.0 + 1.8556 * 0.05);
        let want_r = 1.0 / (1.0 - 1.5748 * 0.1);
        assert!((g[2] / f - want_b).abs() < 1e-3);
        assert!((g[0] / f - want_r).abs() < 1e-3);
    }

    #[test]
    fn smooth_gain_primed_and_bounded() {
        let mut st = AutoWbState::default();
        let first = smooth_gain(&mut st, [1.05, 1.0, 0.95], 0.8, 0.016);
        assert_eq!(first, [1.05, 1.0, 0.95]);
        let next = smooth_gain(&mut st, [1.0, 1.0, 1.0], 0.8, 0.016);
        assert!(next[0] < 1.05 && next[0] > 1.0);
        st.reset();
        assert!(!st.primed && st.gain == [1.0; 3]);
    }

    #[test]
    fn target_wb_gain_stays_finite_on_extreme_negative_chroma() {
        let s = AutoWhiteBalanceSettings::default();
        let g = target_wb_gain(-0.9, -0.9, &s, 1.0);
        for v in g {
            assert!(v.is_finite() && v > 0.0);
        }
    }

    #[test]
    fn indoor_gate_blocks_wb_washout_and_decays_to_neutral() {
        assert_eq!(indoor_outdoor_gate(0.0), 0.0);
        assert_eq!(indoor_outdoor_gate(0.05), 0.0);
        assert_eq!(indoor_outdoor_gate(0.35), 1.0);
        assert_eq!(indoor_outdoor_gate(1.0), 1.0);
        let settings = ColorGradingSettings::default();
        let mut init_gain = [0.9, 1.0, 1.1];
        normalize_luma(&mut init_gain);
        let mut st = AutoWbState {
            gain: init_gain,
            primed: true,
            mean_cb: 0.1,
            mean_cr: 0.1,
        };
        st.update(&settings, None, 60.0, 0.0, 0.1);
        assert!((st.gain[0] - 1.0).abs() < (init_gain[0] - 1.0).abs());
        assert!((st.gain[2] - 1.0).abs() < (init_gain[2] - 1.0).abs());
        assert_eq!(st.mean_cb, 0.0);
        assert_eq!(st.mean_cr, 0.0);
    }
}
