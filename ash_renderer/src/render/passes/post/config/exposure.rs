//! 自动曝光（眼适应）参数配置、测光网格常量与 UBO 打包。

use bevy::prelude::Resource;

use crate::common::bytes::{put_f32, put_u32s};

/// 测光网格（列 / 行）：64×36 = 2304 tile，每 tile 4×4 采样点。
pub const EXPOSURE_TILES_X: u32 = 64;
/// 测光网格行数。
pub const EXPOSURE_TILES_Y: u32 = 36;
/// tile 总数（`measures` 缓冲的 f32 个数、测光 dispatch 的线程数）。
pub const EXPOSURE_TILE_COUNT: u32 = EXPOSURE_TILES_X * EXPOSURE_TILES_Y;
/// 参数 UBO 字节长（10×f32 + 垫，std140 对齐 16）。
pub const EXPOSURE_PARAMS_SIZE: u32 = 48;
/// `measures` 缓冲字节长（9 216 B）。
pub const EXPOSURE_MEASURE_BYTES: u64 = EXPOSURE_TILE_COUNT as u64 * 4;
/// `state` 缓冲字节长（一个 `vec4f`）。
pub const EXPOSURE_STATE_BYTES: u64 = 16;

/// 曝光模式：手动（倍数恒 1）/ 自动（眼适应）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ExposureMode {
    /// 手动：旁路本模块，画面与没有它逐像素相同。
    Manual,
    /// 自动：按帧平均亮度做眼适应。
    #[default]
    Auto,
}

impl ExposureMode {
    /// UBO 标量（`ExposureParams.mode` 偏移 0）。
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        match self {
            Self::Manual => 0,
            Self::Auto => 1,
        }
    }

    /// 协议名称（BRP `exposure_set` / `exposure_get` 唯一字符串表）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Auto => "auto",
        }
    }

    /// 按协议名称解析模式。
    #[must_use]
    pub fn parse_name(name: &str) -> Option<Self> {
        match name {
            "manual" => Some(Self::Manual),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
}

/// 自动曝光参数（BRP `exposure_set` 与面板共写，`PostGpu::prepare` 读取）。
#[derive(Clone, Copy, Debug, PartialEq, Resource)]
pub struct ExposureSettings {
    /// 手动 / 自动。
    pub mode: ExposureMode,
    /// 目标中灰（线性亮度口径）：帧平均亮度等于它时倍数 = 1。
    pub key: f32,
    /// 曝光倍数下限（避免全黑场景把噪声放大到满屏）。
    pub min_scale: f32,
    /// 曝光倍数上限（避免强光场景把画面压死）。
    pub max_scale: f32,
    /// 画面变暗时的适应速率（1/s，即"提亮"方向）。
    pub rate_brighten: f32,
    /// 画面变亮时的适应速率（1/s，即"压暗"方向）。
    pub rate_darken: f32,
}

impl ExposureSettings {
    /// 结合本帧步长 `dt` 组装 UBO 打包输入。
    #[must_use]
    pub(crate) fn to_params_data(self, dt: f32) -> ExposureParamsData {
        ExposureParamsData {
            mode: self.mode.as_u32(),
            key: self.key,
            min_scale: self.min_scale,
            max_scale: self.max_scale,
            rate_brighten: self.rate_brighten,
            rate_darken: self.rate_darken,
            dt,
        }
    }
}

impl Default for ExposureSettings {
    fn default() -> Self {
        // key × BloomSettings::gain = 0.08 固定；min_scale=0.05 留给纯天空/日落压暗，
        // max_scale=12.0 覆盖纯自发光密闭室内与半室内阴影（可无钳位适应至约 -9.85 EV），
        // 同时在极黑负例下保持有界不放大暗部噪点。
        Self {
            mode: ExposureMode::Auto,
            key: 0.01305,
            min_scale: 0.05,
            max_scale: 12.0,
            rate_brighten: 0.7,
            rate_darken: 3.0,
        }
    }
}

/// 参数 UBO 宿主侧取数（[`pack_exposure_params`] 排布）。
#[derive(Clone, Copy, Debug)]
pub struct ExposureParamsData {
    pub mode: u32,
    pub key: f32,
    pub min_scale: f32,
    pub max_scale: f32,
    pub rate_brighten: f32,
    pub rate_darken: f32,
    pub dt: f32,
}

/// 参数打包（偏移按 `shaders/post/exposure.wgsl` 的 `ExposureParams`）。
#[must_use]
pub fn pack_exposure_params(d: &ExposureParamsData) -> [u8; EXPOSURE_PARAMS_SIZE as usize] {
    let mut out = [0u8; EXPOSURE_PARAMS_SIZE as usize];
    put_u32s(
        &mut out,
        0,
        &[d.mode, EXPOSURE_TILES_X, EXPOSURE_TILES_Y, 0],
    );
    put_f32(&mut out, 16, d.key);
    put_f32(&mut out, 20, d.min_scale);
    put_f32(&mut out, 24, d.max_scale);
    put_f32(&mut out, 28, d.rate_brighten);
    put_f32(&mut out, 32, d.rate_darken);
    put_f32(&mut out, 36, d.dt);
    out
}

/// 中性状态字节（适应值 0、倍数 1、均值 0、已初始化位 1）。
#[must_use]
pub fn neutral_state_bytes() -> [u8; EXPOSURE_STATE_BYTES as usize] {
    let mut raw = [0u8; EXPOSURE_STATE_BYTES as usize];
    for (i, value) in [0.0f32, 1.0, 0.0, 1.0].into_iter().enumerate() {
        raw[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    raw
}

/// 测光 dispatch 组数（workgroup = 64 线程）。
#[must_use]
pub fn measure_groups() -> u32 {
    EXPOSURE_TILE_COUNT.div_ceil(64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measure_grid_covers_configured_tiles() {
        assert_eq!(EXPOSURE_TILES_X * EXPOSURE_TILES_Y, EXPOSURE_TILE_COUNT);
        assert_eq!(measure_groups(), EXPOSURE_TILE_COUNT.div_ceil(64));
        assert_eq!(measure_groups(), 36);
    }

    #[test]
    fn params_layout_matches_shader_offsets() {
        let packed = pack_exposure_params(&ExposureParamsData {
            mode: 1,
            key: 0.18,
            min_scale: 0.5,
            max_scale: 6.0,
            rate_brighten: 0.7,
            rate_darken: 3.0,
            dt: 0.016,
        });
        assert_eq!(packed.len(), EXPOSURE_PARAMS_SIZE as usize);
        let u32_at =
            |o: usize| u32::from_le_bytes([packed[o], packed[o + 1], packed[o + 2], packed[o + 3]]);
        let f32_at =
            |o: usize| f32::from_le_bytes([packed[o], packed[o + 1], packed[o + 2], packed[o + 3]]);
        assert_eq!(u32_at(0), 1);
        assert_eq!(u32_at(4), EXPOSURE_TILES_X);
        assert_eq!(u32_at(8), EXPOSURE_TILES_Y);
        assert!((f32_at(16) - 0.18).abs() < 1e-6);
        assert!((f32_at(20) - 0.5).abs() < 1e-6);
        assert!((f32_at(24) - 6.0).abs() < 1e-6);
        assert!((f32_at(28) - 0.7).abs() < 1e-6);
        assert!((f32_at(32) - 3.0).abs() < 1e-6);
        assert!((f32_at(36) - 0.016).abs() < 1e-6);
    }

    fn scale_for(avg_log2: f32, key: f32, min: f32, max: f32) -> f32 {
        (key / bevy::math::ops::exp2(avg_log2)).clamp(min, max)
    }

    #[test]
    fn scale_is_one_at_key_and_clamped() {
        assert!((scale_for(bevy::math::ops::log2(0.18f32), 0.18, 0.5, 6.0) - 1.0).abs() < 1e-5);
        assert!(scale_for(-6.0, 0.18, 0.5, 6.0) > scale_for(-2.0, 0.18, 0.5, 6.0));
        assert!((scale_for(-30.0, 0.18, 0.5, 6.0) - 6.0).abs() < 1e-6);
        assert!((scale_for(30.0, 0.18, 0.5, 6.0) - 0.5).abs() < 1e-6);
    }

    fn adapt_step(
        previous: f32,
        avg_log: f32,
        rate_brighten: f32,
        rate_darken: f32,
        dt: f32,
    ) -> f32 {
        let scene_brighter = avg_log > previous;
        let rate = if scene_brighter {
            rate_darken
        } else {
            rate_brighten
        };
        let blend = (1.0 - bevy::math::ops::exp(-rate * dt.max(0.0))).clamp(0.0, 1.0);
        previous + (avg_log - previous) * blend
    }

    #[test]
    fn bright_adaptation_is_faster_than_dark_adaptation() {
        let s = ExposureSettings::default();
        let step_brighter =
            (adapt_step(-4.0, -2.0, s.rate_brighten, s.rate_darken, 0.2) - (-4.0)).abs();
        let step_darker =
            (adapt_step(-4.0, -6.0, s.rate_brighten, s.rate_darken, 0.2) - (-4.0)).abs();
        assert!(step_brighter > step_darker * 2.0);
    }

    #[test]
    fn default_key_matches_accepted_baseline_exposure() {
        let s = ExposureSettings::default();
        let accepted = scale_for(-6.261, s.key, s.min_scale, s.max_scale);
        assert!((accepted - 1.0).abs() < 0.03);
        let default_sun = scale_for(-7.9, s.key, s.min_scale, s.max_scale);
        assert!((2.5..3.5).contains(&default_sun));
        let sky = scale_for(-2.873, s.key, s.min_scale, s.max_scale);
        assert!((0.05..0.2).contains(&sky));
    }

    #[test]
    fn default_max_scale_covers_dark_indoor_without_unbounded_gain() {
        let s = ExposureSettings::default();
        // 纯自发光暗室（约 -9.5 EV）处于有效调节区间内，不再顶死 4.0 天花板
        let indoor_dark = scale_for(-9.5, s.key, s.min_scale, s.max_scale);
        assert!(indoor_dark > 8.0 && indoor_dark < s.max_scale);
        // 极黑负例（-15 EV）仍安全钳位在 max_scale 上限
        let pitch_black = scale_for(-15.0, s.key, s.min_scale, s.max_scale);
        assert!((pitch_black - s.max_scale).abs() < 1e-6);
    }

    #[test]
    fn default_settings_are_auto_and_bounded() {
        let s = ExposureSettings::default();
        assert_eq!(s.mode, ExposureMode::Auto);
        assert!(s.min_scale > 0.0 && s.min_scale < 1.0);
        assert!(s.max_scale > 1.0);
        assert!(s.rate_brighten < s.rate_darken);
        assert_eq!(ExposureMode::Manual.as_u32(), 0);
        assert_eq!(ExposureMode::Auto.as_u32(), 1);
    }
}
