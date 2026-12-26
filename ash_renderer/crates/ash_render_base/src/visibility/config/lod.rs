//! 可见性通道专属 LOD 迟滞裁决、参数校验与诊断读数；跨层共享的 `LodSettings`/`lod_raw_level` 从底座重导出。

use bevy::prelude::Resource;

pub use ash_render_core::core::contracts::lod::{
    decode_lod_gap_bits, lod_raw_level, LodSettings, MAX_LOD_LEVELS,
};
use ash_render_core::core::port_error::PortError;

/// 迟滞档位裁决：向粗（`raw > prev`）每次至多降一档，且要越过下一档的自然边界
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

/// LOD 诊断读数（帧备料刷新，供外置编辑器与 BRP 读取，不参与渲染决策）。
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
    use super::{lod_hysteresis_level, lod_raw_level, validate_lod_params, MAX_LOD_LEVELS};

    #[test]
    fn hysteresis_state_machine() {
        let t = 256.0f32;
        let h = 0.25f32;
        let max = MAX_LOD_LEVELS;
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
        let max = MAX_LOD_LEVELS;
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
}
