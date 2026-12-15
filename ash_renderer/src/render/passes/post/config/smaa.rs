//! SMAA 开关配置与 `SmaaInfo` 32B UBO 打包（收归 render 层，driver 不再手打字节）。

use ash::vk;
use bevy::prelude::Resource;

use crate::common::bytes::put_f32s;

/// `SmaaInfo` UBO 字节长（`rt_metrics: vec4f` + `flags: vec4f`）。
pub const SMAA_INFO_SIZE: u32 = 32;

/// SMAA 开关（BRP `smaa_set` 与面板共写，`PostGpu::prepare` 读取）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Resource)]
pub struct SmaaSettings {
    pub enabled: bool,
}

impl Default for SmaaSettings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// 打包 32B `SmaaInfo` UBO（`[1/w, 1/h, w, h, enabled, 0, 0, 0]`）。
#[must_use]
pub fn pack_smaa_info(extent: vk::Extent2D, enabled: bool) -> [u8; SMAA_INFO_SIZE as usize] {
    let (w, h) = (extent.width.max(1) as f32, extent.height.max(1) as f32);
    let mut out = [0u8; SMAA_INFO_SIZE as usize];
    put_f32s(
        &mut out,
        0,
        &[1.0 / w, 1.0 / h, w, h, f32::from(enabled), 0.0, 0.0, 0.0],
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_smaa_info_encodes_metrics_and_enabled_flag() {
        let raw = pack_smaa_info(
            vk::Extent2D {
                width: 1600,
                height: 900,
            },
            true,
        );
        let f = |i: usize| f32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap());
        assert!((f(0) - 1.0 / 1600.0).abs() < 1e-7);
        assert!((f(1) - 1.0 / 900.0).abs() < 1e-7);
        assert_eq!(f(2), 1600.0);
        assert_eq!(f(3), 900.0);
        assert_eq!(f(4), 1.0);
        assert_eq!(f(5), 0.0);
        // 零尺寸安全兜底为 1×1，杜绝除零产生 Inf
        let zero = pack_smaa_info(
            vk::Extent2D {
                width: 0,
                height: 0,
            },
            false,
        );
        let fz = |i: usize| f32::from_le_bytes(zero[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!(fz(0), 1.0);
        assert_eq!(fz(4), 0.0);
    }
}
