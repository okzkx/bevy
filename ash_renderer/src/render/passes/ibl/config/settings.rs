//! 环境光照设置与参数范围真源（宿主真源；面板与 BRP `ibl_set` 同源）。

use std::ops::RangeInclusive;

use crate::render::stats::frame_trace::SegmentOutcome;

/// IBL 漫反射编码：SH-L2（默认）。
pub const IBL_MODE_SH_L2: u32 = 0;
/// IBL 漫反射编码：GlobalProbe 16 桶（与 patch 同格式的兜底编码）。
pub const IBL_MODE_PROBE16: u32 = 1;

/// IBL 参数范围唯一真源（端口校验与调试面板滑杆共享）。
pub struct IblParamRanges {
    /// 调试面板强度滑杆建议上限（BRP 允许任意非负有限值）。
    pub intensity_ui: RangeInclusive<f32>,
}

/// IBL 参数范围常量表。
pub const IBL_PARAM_RANGES: IblParamRanges = IblParamRanges {
    intensity_ui: 0.0..=10.0,
};

/// 环境光照设置（宿主真源；BRP `ibl_set` 与帧 UBO 同源）。
#[derive(Clone, Copy, Debug, bevy::prelude::Resource)]
pub struct IblSettings {
    /// IBL 开关：关 = 不录捕获链、合成/透明回 `albedo · ambient_color`（逐位一致）。
    /// 默认开（默认画质档位）；关闭后仍保持不经 IBL 的环境基线。
    pub enabled: bool,
    /// IBL 强度倍数（漫反射与高光同乘）。
    pub intensity: f32,
    /// 漫反射编码（帧 UBO `ibl_mode`）：[`IBL_MODE_SH_L2`] 或 [`IBL_MODE_PROBE16`]。
    pub mode: u32,
}

impl IblSettings {
    /// 漫反射编码的字符串名（与 `ibl_set` 的入参同一名称表）。
    #[must_use]
    pub const fn mode_name(mode: u32) -> &'static str {
        if mode == IBL_MODE_PROBE16 {
            "probe16"
        } else {
            "sh_l2"
        }
    }

    /// 自报本帧 IBL 追踪结论（开关关 → Disabled；天空关 → AutoSkipped；开且无待烘焙 → RecordedNote）。
    ///
    /// 天空是 IBL 的上游：天空关掉时 UBO 侧 `ibl_enabled = 0`（回退常量环境光），即使
    /// `IblSettings.enabled == true` 也不会捕获或注入 IBL。
    #[must_use]
    pub fn trace_outcome(&self, sky_enabled: bool, has_bake: bool) -> SegmentOutcome {
        if !self.enabled {
            SegmentOutcome::Disabled("IblSettings.enabled=false")
        } else if !sky_enabled {
            SegmentOutcome::AutoSkipped("天空关（回退常量环境光）")
        } else if has_bake {
            SegmentOutcome::Recorded
        } else {
            SegmentOutcome::RecordedNote("本帧仅应用（无待烘焙）")
        }
    }
}

impl Default for IblSettings {
    fn default() -> Self {
        // 默认开：默认画质档位；A/B 仍可关回环境基线。
        Self {
            enabled: true,
            intensity: 1.0,
            mode: IBL_MODE_SH_L2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ibl_trace_outcome_covers_every_upstream_and_bake_branch() {
        let mut ibl = IblSettings::default();
        assert_eq!(ibl.trace_outcome(true, true), SegmentOutcome::Recorded);
        assert_eq!(
            ibl.trace_outcome(true, false),
            SegmentOutcome::RecordedNote("本帧仅应用（无待烘焙）")
        );
        // 天空关闭时 IBL 被上游自动跳过（优先于 has_bake）
        assert_eq!(
            ibl.trace_outcome(false, true),
            SegmentOutcome::AutoSkipped("天空关（回退常量环境光）")
        );
        assert_eq!(
            ibl.trace_outcome(false, false),
            SegmentOutcome::AutoSkipped("天空关（回退常量环境光）")
        );

        ibl.enabled = false;
        assert_eq!(
            ibl.trace_outcome(true, true),
            SegmentOutcome::Disabled("IblSettings.enabled=false")
        );
        assert_eq!(
            ibl.trace_outcome(false, false),
            SegmentOutcome::Disabled("IblSettings.enabled=false")
        );
    }
}
