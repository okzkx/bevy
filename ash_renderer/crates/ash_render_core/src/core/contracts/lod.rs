//! GPU LOD 选档配置、参数校验与 CPU 参照纯函数（与 `lod_select.wgsl` 逐位同式）。

use bevy::prelude::Resource;

use crate::core::port_error::PortError;

/// 每实例槽的 LOD 档数：0 = 基准 mesh（与对象记录相同），1..3 = 渐粗变体或缺席。
pub const MAX_LOD_LEVELS: u32 = 4;

/// 把 GPU 缺口位图字解码为置位的 LOD 档位号列表。
#[must_use]
pub fn decode_lod_gap_bits(bits: u32) -> Vec<u32> {
    (0..MAX_LOD_LEVELS)
        .filter(|level| (bits >> level) & 1 == 1)
        .collect()
}

/// 屏幕覆盖尺寸 → 自然档位：`floor(log2(threshold / s))`，`s` 每减半升一档，
/// clamp 进 `[0, max_levels-1]`（`s ≥ 阈值` → 0 最细档；完全离屏 `s=0` → 最粗档）。
#[must_use]
pub fn lod_raw_level(size_px: f32, threshold_px: f32, max_levels: u32) -> u32 {
    let s = size_px.max(1.0);
    let raw = bevy::math::ops::log2(threshold_px.max(1.0) / s).floor();
    (raw as i64).clamp(0, i64::from(max_levels) - 1) as u32
}

/// 迟滞档位裁决：向粗（`raw > prev`）每次至多降一档，且要越过**下一档**的自然边界
/// `×(1−h)` 才动；向细（`raw < prev`）即时升档，相等保持。
#[must_use]
pub fn lod_hysteresis_level(
    raw: u32,
    prev: u32,
    size_px: f32,
    threshold_px: f32,
    hysteresis: f32,
    max_levels: u32,
) -> u32 {
    let prev = prev.min(max_levels - 1);
    if raw > prev {
        let next = prev + 1;
        let boundary = threshold_px * bevy::math::ops::exp2(-(next as f32));
        if size_px <= boundary * (1.0 - hysteresis) {
            next
        } else {
            prev
        }
    } else {
        raw
    }
}

/// 校验 LOD 选档参数（阈值须为有限正数，迟滞须 ∈ `[0, 1)`）。
///
/// # Errors
/// 任一给定参数越界或非有限值时返回 [`PortError::InvalidParams`]。
pub fn validate_lod_params(
    threshold_px: Option<f32>,
    hysteresis: Option<f32>,
) -> Result<(), PortError> {
    if let Some(threshold) = threshold_px
        && (!threshold.is_finite() || threshold <= 0.0)
    {
        return Err(PortError::InvalidParams(format!(
            "threshold_px {threshold} 非法（须为有限正数）"
        )));
    }
    if let Some(hyst) = hysteresis
        && (!hyst.is_finite() || !(0.0..1.0).contains(&hyst))
    {
        return Err(PortError::InvalidParams(format!(
            "hysteresis {hyst} 非法（须为有限值且 ∈ [0,1)）"
        )));
    }
    Ok(())
}

/// LOD 开关与判据参数（egui checkbox 与 BRP `lod_set_enabled`/`lod_set_params` 写）。
/// 关 = 不 dispatch 选档，由录制阶段 GPU `cmd_fill_buffer` 把档位环填 0（最细档）。
#[derive(Resource, Clone, Copy, Debug)]
pub struct LodSettings {
    pub enabled: bool,
    /// 档位阈值（像素）：屏幕覆盖 ≥ 此值 = 最细档 0。
    pub threshold_px: f32,
    /// 迟滞系数 `h ∈ [0,1)`：向粗切换需越过自然边界 `×(1−h)`。
    pub hysteresis: f32,
}

impl Default for LodSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold_px: 256.0,
            hysteresis: 0.25,
        }
    }
}

/// LOD 诊断读数（帧备料刷新，egui 面板/BRP 读）。只做计量，不得用它决定画什么。
#[derive(Resource, Default, Clone, Copy, Debug)]
pub struct LodDiagnostics {
    /// LOD 开关快照。
    pub enabled: bool,
    /// 本帧是否实际 dispatch（`enabled ∧ 场内有实例槽`）。
    pub dispatched: bool,
    /// dispatch 上界（实例槽 bump bound）。
    pub bound: u32,
    /// 档位分布（在场可绘行中各档行数）。
    pub level_counts: [u32; MAX_LOD_LEVELS as usize],
    /// 参与统计的行数（= 本帧 DrawList 可绘行数）。
    pub rows_compared: usize,
    /// 读数所属帧槽。
    pub marks_frame: usize,
}

#[cfg(test)]
mod tests {
    use super::{
        decode_lod_gap_bits, lod_hysteresis_level, lod_raw_level, validate_lod_params,
        MAX_LOD_LEVELS as MAX_LEVELS,
    };

    #[test]
    fn raw_level_bands() {
        let t = 256.0f32;
        let max = MAX_LEVELS;
        assert_eq!(lod_raw_level(t, t, max), 0, "s = 阈值 → 最细档");
        assert_eq!(lod_raw_level(t * 2.0, t, max), 0, "s > 阈值 → 最细档");
        assert_eq!(lod_raw_level(t * 0.99, t, max), 0);
        assert_eq!(lod_raw_level(t / 2.0, t, max), 1, "s = T/2 → 档 1");
        assert_eq!(lod_raw_level(t / 3.9, t, max), 1, "s ∈ (T/4, T/2] → 档 1");
        assert_eq!(lod_raw_level(t / 4.0, t, max), 2, "s = T/4 → 档 2");
        assert_eq!(lod_raw_level(t / 8.0, t, max), 3, "s = T/8 → 档 3");
        assert_eq!(lod_raw_level(0.0, t, max), 3, "完全离屏 → 最粗档");
        assert_eq!(lod_raw_level(0.001, t, max), 3);
    }

    #[test]
    fn hysteresis_state_machine() {
        let t = 256.0f32;
        let h = 0.25f32;
        let max = MAX_LEVELS;
        assert_eq!(lod_hysteresis_level(1, 1, t / 2.0, t, h, max), 1);
        assert_eq!(lod_hysteresis_level(0, 2, t, t, h, max), 0);
        assert_eq!(lod_hysteresis_level(1, 0, t * 0.4, t, h, max), 0);
        assert_eq!(lod_hysteresis_level(1, 0, t * 0.3, t, h, max), 1);
        assert_eq!(lod_hysteresis_level(1, 1, t * 0.4, t, h, max), 1);
        assert_eq!(lod_hysteresis_level(0, 99, t, t, h, max), 0);
    }

    #[test]
    fn hysteresis_steps_coarse_one_level_per_tick() {
        let t = 256.0f32;
        let h = 0.25f32;
        let max = MAX_LEVELS;
        let s = 30.0f32;
        assert_eq!(lod_raw_level(s, t, max), 3);
        assert_eq!(lod_hysteresis_level(3, 0, s, t, h, max), 1);
        assert_eq!(lod_hysteresis_level(3, 1, s, t, h, max), 2);
        assert_eq!(lod_hysteresis_level(3, 2, s, t, h, max), 2);
        assert_eq!(lod_hysteresis_level(3, 2, 24.0, t, h, max), 3);
    }

    #[test]
    fn validate_lod_params_rejects_bad_inputs() {
        assert!(validate_lod_params(Some(256.0), Some(0.25)).is_ok());
        assert!(validate_lod_params(Some(0.0), None).is_err());
        assert!(validate_lod_params(Some(f32::NAN), None).is_err());
        assert!(validate_lod_params(None, Some(1.0)).is_err());
        assert!(validate_lod_params(None, Some(-0.1)).is_err());
    }

    #[test]
    fn decode_lod_gap_bits_unpacks_set_levels() {
        assert_eq!(decode_lod_gap_bits(0b101), vec![0, 2]);
        assert_eq!(decode_lod_gap_bits(0b1010), vec![1, 3]);
        assert!(decode_lod_gap_bits(0).is_empty());
    }
}
