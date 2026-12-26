//! 跨层共享的 GPU LOD 常量、缺口位图解码、自然档位函数与设置资源（供场景驻留、可见性与驱动共用）。

use bevy::prelude::Resource;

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

/// LOD 开关与判据参数（外置编辑器与 BRP `lod_set_enabled`/`lod_set_params` 写）。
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

#[cfg(test)]
mod tests {
    use super::{decode_lod_gap_bits, lod_raw_level, MAX_LOD_LEVELS};

    #[test]
    fn raw_level_bands() {
        let t = 256.0f32;
        let max = MAX_LOD_LEVELS;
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
    fn decode_lod_gap_bits_unpacks_set_levels() {
        assert_eq!(decode_lod_gap_bits(0b101), vec![0, 2]);
        assert_eq!(decode_lod_gap_bits(0b1010), vec![1, 3]);
        assert!(decode_lod_gap_bits(0).is_empty());
    }
}
