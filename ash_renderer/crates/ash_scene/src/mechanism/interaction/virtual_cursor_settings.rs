//! 远程虚拟鼠标 2D 光标显示配置（`overlay` 面板与 `remote` BRP 同源读写）。

use std::ops::RangeInclusive;

use bevy::prelude::*;

/// 静止自动隐藏超时范围（秒；`0.0` 表示常驻不自动隐藏）。
pub const VIRTUAL_CURSOR_TIMEOUT_RANGE: RangeInclusive<f32> = 0.0..=60.0;
/// 虚拟光标显示缩放倍数范围。
pub const VIRTUAL_CURSOR_SCALE_RANGE: RangeInclusive<f32> = 0.5..=2.5;

/// 远程虚拟鼠标 2D 光标显示开关与参数（内存态，不写盘、不影响输入仲裁）。
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct VirtualCursorSettings {
    /// 总开关：默认开启；无虚拟输入时不绘制，关闭后立清零残留。
    pub enabled: bool,
    /// 静止超过该秒数后自动隐藏（按住任意键期间不计时；`0.0` = 常驻显示）。
    pub idle_timeout_secs: f32,
    /// 2D 光标整体绘制缩放倍数（默认 `1.0`）。
    pub scale: f32,
}

impl Default for VirtualCursorSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            idle_timeout_secs: 5.0,
            scale: 1.0,
        }
    }
}

impl VirtualCursorSettings {
    /// 把所有浮点参数修正到合法有限区间（非有限值回退默认）。
    pub fn clamp_all(&mut self) {
        let defaults = Self::default();
        self.idle_timeout_secs = if self.idle_timeout_secs.is_finite() {
            self.idle_timeout_secs.clamp(
                *VIRTUAL_CURSOR_TIMEOUT_RANGE.start(),
                *VIRTUAL_CURSOR_TIMEOUT_RANGE.end(),
            )
        } else {
            defaults.idle_timeout_secs
        };
        self.scale = if self.scale.is_finite() {
            self.scale.clamp(
                *VIRTUAL_CURSOR_SCALE_RANGE.start(),
                *VIRTUAL_CURSOR_SCALE_RANGE.end(),
            )
        } else {
            defaults.scale
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_all_handles_bounds_and_non_finite() {
        let mut settings = VirtualCursorSettings {
            enabled: false,
            idle_timeout_secs: -3.0,
            scale: 9.0,
        };
        settings.clamp_all();
        assert!(!settings.enabled);
        assert_eq!(settings.idle_timeout_secs, 0.0);
        assert_eq!(settings.scale, *VIRTUAL_CURSOR_SCALE_RANGE.end());

        settings.idle_timeout_secs = f32::NAN;
        settings.scale = f32::INFINITY;
        settings.clamp_all();
        assert_eq!(
            settings.idle_timeout_secs,
            VirtualCursorSettings::default().idle_timeout_secs
        );
        assert_eq!(settings.scale, VirtualCursorSettings::default().scale);
    }
}
