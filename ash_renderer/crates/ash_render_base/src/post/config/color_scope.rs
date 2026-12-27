//! 颜色校验配置、bins 布局常量与快照解析（纯 CPU，面板与 BRP 共用同一口径）。

use ash::vk;
use bevy::prelude::Resource;

use ash_render_core::error::{Result, VulkanError};

/// 采样步长：每 4 像素取 1（1600×900 约 9 万样本）。
pub const COLOR_SCOPE_STRIDE: u32 = 4;
/// 头区 u32 数。
pub const COLOR_SCOPE_HEADER_U32: u32 = 16;
/// 单个域的 u32 数：luma 256 + RGB 3×256 + 计数 5（样本 / 低于轴 / 高于轴 / ≤0 / ≥1）。
pub const COLOR_SCOPE_DOMAIN_U32: u32 = 1029;
/// C 域色度图边长。
pub const COLOR_SCOPE_CBCR_EDGE: u32 = 64;
/// C 域色度 u32 数。
pub const COLOR_SCOPE_CBCR_U32: u32 = COLOR_SCOPE_CBCR_EDGE * COLOR_SCOPE_CBCR_EDGE;
/// bins 总 u32 数（7 199，约 28.8 KB）。
pub const COLOR_SCOPE_BINS_U32: u32 =
    COLOR_SCOPE_HEADER_U32 + 3 * COLOR_SCOPE_DOMAIN_U32 + COLOR_SCOPE_CBCR_U32;
/// bins 字节长。
pub const COLOR_SCOPE_BINS_BYTES: u64 = COLOR_SCOPE_BINS_U32 as u64 * 4;
/// bins magic（`"CSCP"` 小端）：面板/BRP 据此判断还没采过样。
pub const COLOR_SCOPE_MAGIC: u32 = u32::from_le_bytes(*b"CSCP");

/// 采样 compute 的 push constant 字节数（u32 采样帧号 + f32 校色 EV + 3×f32 线性白平衡增益）。
pub const COLOR_SCOPE_PUSH_BYTES: u32 = 20;

/// A/B 直方图的 EV 下限（与 `shaders/post/color_scope.wgsl` 的 `AXIS_MIN_EV` 同源）。
pub const COLOR_SCOPE_AXIS_MIN_EV: f32 = -16.0;
/// A/B 直方图的 EV 跨度（与 shader 的 `AXIS_EV_SPAN` 同源）。
pub const COLOR_SCOPE_AXIS_SPAN_EV: f32 = 24.0;

/// 头里宽 / 高 / 帧号的下标。
pub const COLOR_SCOPE_HEADER_WIDTH: usize = 2;
pub const COLOR_SCOPE_HEADER_HEIGHT: usize = 3;
pub const COLOR_SCOPE_HEADER_FRAME: usize = 4;

/// 颜色校验开关（egui「颜色」页与 BRP `color_scope_set` 写同一份）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Resource)]
pub struct ColorScopeSettings {
    /// 显式总开关，默认关：关时整段录制跳过，命令序列与没有本模块时相同。
    pub enabled: bool,
    /// 单帧采样请求：为真时录制一帧后自动清回 `false`，不改变 `enabled`。
    pub once: bool,
}

/// 采样 dispatch 组数（workgroup = 8×8，覆盖 stride 抽样的网格）。
#[must_use]
pub fn color_scope_groups(extent: vk::Extent2D) -> (u32, u32) {
    (
        extent.width.div_ceil(COLOR_SCOPE_STRIDE).div_ceil(8).max(1),
        extent
            .height
            .div_ceil(COLOR_SCOPE_STRIDE)
            .div_ceil(8)
            .max(1),
    )
}

/// 三域代号：A = 原始 HDR，B = 曲线输入色，C = tonemap 后的 LDR。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorScopeDomain {
    /// 原始 HDR（未加 Bloom、未乘曝光）。
    A,
    /// 曲线输入色（present 同式）。
    B,
    /// tonemap 写出的 LDR（sRGB 目标）。
    C,
}

impl ColorScopeDomain {
    /// 该域在 bins 里的起始下标（16 字节头之后；与 shader 的 `BASE_A/B/C` 对应）。
    #[must_use]
    pub const fn base(self) -> u32 {
        COLOR_SCOPE_HEADER_U32
            + match self {
                Self::A => 0,
                Self::B => COLOR_SCOPE_DOMAIN_U32,
                Self::C => 2 * COLOR_SCOPE_DOMAIN_U32,
            }
    }

    /// 轴类型协议名（`log2_ev` 或 `srgb_unit`）。
    #[must_use]
    pub const fn axis_name(self) -> &'static str {
        match self {
            Self::A | Self::B => "log2_ev",
            Self::C => "srgb_unit",
        }
    }
}

/// 一个域的计数五项（与 shader 的 `CNT_*` 对应）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColorScopeCounts {
    pub samples: u32,
    pub below: u32,
    pub above: u32,
    pub zero: u32,
    pub clip: u32,
}

/// 一个域的越轴/钳位比例（0…1，分母是该域样本数）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ColorScopeRatios {
    pub below: f32,
    pub above: f32,
    pub zero: f32,
    pub clip: f32,
}

/// 一次 bins 快照（头 + 原始 u32 区），面板与 BRP 共用同一解析口径。
#[derive(Clone, Debug)]
pub struct ColorScopeSnapshot {
    /// 头 16 个 u32（magic / stride / 宽 / 高 / 帧号 / 曝光快照 4×f32 / 保留）。
    pub header: [u32; COLOR_SCOPE_HEADER_U32 as usize],
    /// 全量 bins（长度 [`COLOR_SCOPE_BINS_U32`]）。
    pub bins: Vec<u32>,
    /// GPU 写入的 32 位采样帧号（提升为 `u64` 供主机侧计算帧龄）。
    frame_index: u64,
}

impl ColorScopeSnapshot {
    /// 从 GPU 回读原始小端字节流构造快照。
    ///
    /// # Errors
    /// 字节总长与 [`COLOR_SCOPE_BINS_BYTES`] 不符。
    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != COLOR_SCOPE_BINS_BYTES as usize {
            return Err(VulkanError::Contract(format!(
                "颜色校验 bins 读回 {} B，期望 {COLOR_SCOPE_BINS_BYTES} B",
                bytes.len()
            )));
        }
        let bins: Vec<u32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect();
        let header: [u32; COLOR_SCOPE_HEADER_U32 as usize] = std::array::from_fn(|i| bins[i]);
        Ok(Self {
            header,
            frame_index: u64::from(header[COLOR_SCOPE_HEADER_FRAME]),
            bins,
        })
    }

    #[must_use]
    pub fn magic_ok(&self) -> bool {
        self.header[0] == COLOR_SCOPE_MAGIC
    }

    #[must_use]
    pub fn extent(&self) -> (u32, u32) {
        (
            self.header[COLOR_SCOPE_HEADER_WIDTH],
            self.header[COLOR_SCOPE_HEADER_HEIGHT],
        )
    }

    #[must_use]
    pub fn frame_index(&self) -> u64 {
        self.frame_index
    }

    #[must_use]
    pub fn exposure_state(&self) -> [f32; 4] {
        std::array::from_fn(|i| f32::from_bits(self.header[5 + i]))
    }

    #[must_use]
    pub fn luma(&self, domain: ColorScopeDomain) -> &[u32] {
        let base = domain.base() as usize;
        &self.bins[base..base + 256]
    }

    #[must_use]
    pub fn rgb(&self, domain: ColorScopeDomain, ch: usize) -> &[u32] {
        let base = domain.base() as usize + 256 * (ch + 1);
        &self.bins[base..base + 256]
    }

    #[must_use]
    pub fn counts(&self, domain: ColorScopeDomain) -> ColorScopeCounts {
        let at = |i: usize| self.bins[domain.base() as usize + 1024 + i];
        ColorScopeCounts {
            samples: at(0),
            below: at(1),
            above: at(2),
            zero: at(3),
            clip: at(4),
        }
    }

    #[must_use]
    pub fn cbcr(&self) -> &[u32] {
        let base = (COLOR_SCOPE_HEADER_U32 + 3 * COLOR_SCOPE_DOMAIN_U32) as usize;
        &self.bins[base..base + COLOR_SCOPE_CBCR_U32 as usize]
    }

    /// B 域亮度中枢的近似参考（EV）：截尾测光 `avg_log2` + `log2(scale)`（未含额外 EV 偏移与非中性白平衡）。
    #[must_use]
    pub fn expected_b_mean(&self) -> Option<f32> {
        let state = self.exposure_state();
        let scale = state[1];
        if !(scale.is_finite() && scale > 0.0) {
            return None;
        }
        Some(state[2] + bevy::math::ops::log2(scale))
    }

    #[must_use]
    pub fn axis_bin_ev(bin: usize) -> f32 {
        let step = COLOR_SCOPE_AXIS_SPAN_EV / 256.0;
        COLOR_SCOPE_AXIS_MIN_EV + (bin as f32 + 0.5) * step
    }

    /// luma 直方图按 bin 中心加权的均值（A/B 单位 EV，C 单位 sRGB 0…1）。
    #[must_use]
    pub fn mean_axis(&self, domain: ColorScopeDomain) -> Option<f32> {
        let counts = self.counts(domain);
        if counts.samples == 0 {
            return None;
        }
        let weighted: f64 = self
            .luma(domain)
            .iter()
            .enumerate()
            .filter(|&(_, &n)| n > 0)
            .map(|(i, &n)| {
                let center = match domain {
                    ColorScopeDomain::A | ColorScopeDomain::B => Self::axis_bin_ev(i),
                    ColorScopeDomain::C => (i as f32 + 0.5) / 256.0,
                };
                f64::from(n) * f64::from(center)
            })
            .sum();
        Some((weighted / f64::from(counts.samples)) as f32)
    }

    /// A/B 域按 luma 直方图算的 log2 均值（保持既有方法名兼容面板调用）。
    #[must_use]
    pub fn mean_log2(&self, domain: ColorScopeDomain) -> Option<f32> {
        self.mean_axis(domain)
    }

    #[must_use]
    pub fn ratios(&self, domain: ColorScopeDomain) -> Option<ColorScopeRatios> {
        let counts = self.counts(domain);
        if counts.samples == 0 {
            return None;
        }
        let n = counts.samples as f32;
        let ratio = |v: u32| v as f32 / n;
        Some(ColorScopeRatios {
            below: ratio(counts.below),
            above: ratio(counts.above),
            zero: ratio(counts.zero),
            clip: ratio(counts.clip),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash_common::bytes::put_u32s;

    #[test]
    fn domain_bases_are_after_header() {
        assert_eq!(ColorScopeDomain::A.base(), 16);
        assert_eq!(ColorScopeDomain::B.base(), 16 + COLOR_SCOPE_DOMAIN_U32);
        assert_eq!(ColorScopeDomain::C.base(), 16 + 2 * COLOR_SCOPE_DOMAIN_U32);
        let cbcr = COLOR_SCOPE_HEADER_U32 + 3 * COLOR_SCOPE_DOMAIN_U32 + COLOR_SCOPE_CBCR_U32;
        assert_eq!(cbcr, COLOR_SCOPE_BINS_U32);
    }

    #[test]
    fn bins_layout_matches_shader_constants() {
        assert_eq!(COLOR_SCOPE_DOMAIN_U32, 1029);
        assert_eq!(COLOR_SCOPE_HEADER_U32, 16);
        assert_eq!(COLOR_SCOPE_BINS_U32, 7199);
        assert_eq!(COLOR_SCOPE_BINS_BYTES, 28796);
    }

    #[test]
    fn header_magic_matches_shader_literal() {
        assert_eq!(COLOR_SCOPE_MAGIC, 0x5043_5343);
        let mut raw = [0u8; 64];
        put_u32s(
            &mut raw,
            0,
            &[COLOR_SCOPE_MAGIC, COLOR_SCOPE_STRIDE, 1600, 900, 7],
        );
        let u32_at = |o: usize| u32::from_le_bytes([raw[o], raw[o + 1], raw[o + 2], raw[o + 3]]);
        assert_eq!(u32_at(0), COLOR_SCOPE_MAGIC);
        assert_eq!(u32_at(4), COLOR_SCOPE_STRIDE);
        assert_eq!(u32_at(8), 1600);
        assert_eq!(u32_at(12), 900);
        assert_eq!(u32_at(16), 7);
        assert_eq!(u32_at(20), 0);
    }

    #[test]
    fn groups_cover_stride_grid() {
        assert_eq!(
            color_scope_groups(vk::Extent2D {
                width: 1600,
                height: 900,
            }),
            (50, 29)
        );
        assert_eq!(
            color_scope_groups(vk::Extent2D {
                width: 1,
                height: 1,
            }),
            (1, 1)
        );
    }
}
