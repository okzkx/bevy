//! Bloom 与 Tonemap 参数配置、UBO 布局镜像及打包函数。

use bevy::prelude::Resource;

use crate::common::bytes::put_f32;

/// 降/升采样级数（半分辨率逐级）。
pub const BLOOM_LEVELS: usize = 5;

/// 参数 UBO 字节长（6×f32 + 2×f32 垫，std140 对齐 16）。
pub const BLOOM_PARAMS_SIZE: u32 = 32;

/// 参数 UBO 宿主侧取数（[`pack_bloom_params`] 排布）。
#[derive(Clone, Copy, Debug)]
pub struct BloomParamsData {
    /// bloom 线性叠加系数（tonemap 前叠加）。
    pub strength: f32,
    /// bloom 开关（0/1）。
    pub enabled: f32,
    /// tonemap 开关（0/1，供 BRP A/B 对照；调试显示模式另由 render mode 旁路）。
    pub tonemap: f32,
    /// 曲线（0=Narkowicz / 1=ACES，见 [`TonemapCurve`]）。
    pub curve: f32,
    /// 亮度增益：tonemap 前 AP1 颜色乘它（1.0 = 纯 ACES，1.667 = ACES_LEGACY 观感）。
    pub gain: f32,
    /// 校色强度：曲线末端的 `mix` 系数，0 = 曝光后线性钳位、1 = 完整曲线。
    pub tonemap_strength: f32,
}

#[repr(C)]
struct BloomParamsLayout {
    strength: f32,
    enabled: f32,
    tonemap: f32,
    curve: f32,
    gain: f32,
    tonemap_strength: f32,
    _pad: [f32; 2],
}

const _: () = {
    assert!(std::mem::size_of::<BloomParamsLayout>() as u32 == BLOOM_PARAMS_SIZE);
};

/// 参数打包（偏移按 `BloomParamsLayout` 排布，标量小端走 [`crate::common::bytes`]）。
#[must_use]
pub fn pack_bloom_params(d: &BloomParamsData) -> [u8; BLOOM_PARAMS_SIZE as usize] {
    let mut out = [0u8; BLOOM_PARAMS_SIZE as usize];
    put_f32(&mut out, 0, d.strength);
    put_f32(&mut out, 4, d.enabled);
    put_f32(&mut out, 8, d.tonemap);
    put_f32(&mut out, 12, d.curve);
    put_f32(&mut out, 16, d.gain);
    put_f32(&mut out, 20, d.tonemap_strength);
    out
}

/// 色调映射曲线：Narkowicz 近似拟合（对照用）或完整 ACES（默认）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TonemapCurve {
    Narkowicz,
    #[default]
    FilamentAces,
}

impl TonemapCurve {
    /// UBO 标量（`BloomParamsLayout.curve` 偏移）。
    #[must_use]
    pub fn as_f32(self) -> f32 {
        match self {
            Self::Narkowicz => 0.0,
            Self::FilamentAces => 1.0,
        }
    }

    /// 协议名称（BRP `bloom_set` 唯一字符串表）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Narkowicz => "narkowicz",
            Self::FilamentAces => "filament",
        }
    }

    /// 按协议名称解析曲线。
    #[must_use]
    pub fn parse_name(name: &str) -> Option<Self> {
        match name {
            "narkowicz" => Some(Self::Narkowicz),
            "filament" => Some(Self::FilamentAces),
            _ => None,
        }
    }
}

/// Bloom 开关与参数（BRP `bloom_set` 与面板共写，`PostGpu::prepare` 读取）。
#[derive(Clone, Copy, Debug, PartialEq, Resource)]
pub struct BloomSettings {
    pub enabled: bool,
    pub strength: f32,
    pub tonemap: bool,
    pub curve: TonemapCurve,
    pub gain: f32,
    /// 校色强度（0…=1）：末端 `mix`，1.0 = 完整曲线。
    pub tonemap_strength: f32,
}

impl BloomSettings {
    /// 转为本帧 UBO 打包输入。
    #[must_use]
    pub(crate) fn to_params_data(self) -> BloomParamsData {
        BloomParamsData {
            strength: self.strength,
            enabled: f32::from(self.enabled),
            tonemap: f32::from(self.tonemap),
            curve: self.curve.as_f32(),
            gain: self.gain,
            tonemap_strength: self.tonemap_strength,
        }
    }
}

impl Default for BloomSettings {
    fn default() -> Self {
        // gain 与曝光 key 配平（key × gain = 0.08），纯天空/日落由 min_scale = 0.05 接管压暗。
        Self {
            enabled: true,
            strength: 0.04,
            tonemap: true,
            curve: TonemapCurve::default(),
            gain: 6.13,
            tonemap_strength: 1.0,
        }
    }
}
