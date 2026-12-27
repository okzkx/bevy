//! 跨层共享的自动曝光模式与参数配置资源（供场景自动构图、后处理与远程协议共用）。

use bevy::prelude::Resource;

/// 曝光模式：手动（倍数恒 1）/ 自动（眼适应）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ExposureMode {
    /// 手动：旁路眼适应，画面曝光倍数恒为 1。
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

/// 室内默认自动曝光中灰（线性亮度口径）。
pub const DEFAULT_INDOOR_EXPOSURE_KEY: f32 = 0.01305;
/// 户外大场景默认自动曝光中灰（线性亮度口径）。
pub const DEFAULT_OUTDOOR_EXPOSURE_KEY: f32 = 0.028;
/// 判定户外大场景的包围盒对角线阈值（米，场景自动框景与切场曝光同步单一真源）。
pub const DEFAULT_OUTDOOR_DIAGONAL_M: f32 = 150.0;

/// 自动曝光参数（BRP `exposure_set` 与场景构图共写，`PostGpu::prepare` 读取）。
#[derive(Clone, Copy, Debug, PartialEq, Resource)]
pub struct ExposureSettings {
    /// 手动 / 自动。
    pub mode: ExposureMode,
    /// 目标中灰（线性亮度口径）：帧平均亮度等于它时倍数 = 1。
    pub key: f32,
    /// 是否由用户或远程协议显式设定过 `key`（为真时切场景不自动覆盖）。
    pub key_user_override: bool,
    /// 曝光倍数下限（避免强光场景把画面压死或过度降噪）。
    pub min_scale: f32,
    /// 曝光倍数上限（避免全黑场景把噪声放大到满屏）。
    pub max_scale: f32,
    /// 画面变暗时的适应速率（1/s，提亮方向）。
    pub rate_brighten: f32,
    /// 画面变亮时的适应速率（1/s，压暗方向）。
    pub rate_darken: f32,
}

impl Default for ExposureSettings {
    fn default() -> Self {
        // key × BloomSettings::gain = 0.08 固定；min_scale=0.05 压暗强天空，
        // max_scale=12.0 覆盖纯自发光暗室并在全黑场景保持有界。
        Self {
            mode: ExposureMode::Auto,
            key: DEFAULT_INDOOR_EXPOSURE_KEY,
            key_user_override: false,
            min_scale: 0.05,
            max_scale: 12.0,
            rate_brighten: 0.7,
            rate_darken: 3.0,
        }
    }
}
