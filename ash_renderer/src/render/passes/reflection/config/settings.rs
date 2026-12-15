//! 屏幕空间反射设置与参数范围唯一真源：BRP `ssr_set` 与调试面板共读，消除双份硬编码漂移。

use std::ops::RangeInclusive;

use bevy::prelude::Resource;

/// SSR 参数范围唯一真源：同时定义 BRP 合法校验域与调试面板 UI 常用子区间。
pub struct SsrParamRanges {
    /// 步进次数合法域（BRP）。
    pub steps_valid: RangeInclusive<u32>,
    /// 步进次数 UI 常用滑杆区间。
    pub steps_ui: RangeInclusive<u32>,
    /// 最大步进距离合法域（米，BRP）。
    pub max_distance_valid: RangeInclusive<f32>,
    /// 最大步进距离 UI 常用滑杆区间（米）。
    pub max_distance_ui: RangeInclusive<f32>,
    /// 命中厚度容差合法域（米，BRP）。
    pub thickness_valid: RangeInclusive<f32>,
    /// 命中厚度容差 UI 常用滑杆区间（米）。
    pub thickness_ui: RangeInclusive<f32>,
    /// 粗糙度门控合法域与 UI 区间。
    pub roughness_cutoff: RangeInclusive<f32>,
    /// 屏幕边缘淡出合法域（BRP）。
    pub edge_fade_valid: RangeInclusive<f32>,
    /// 屏幕边缘淡出 UI 常用滑杆区间。
    pub edge_fade_ui: RangeInclusive<f32>,
    /// 反射强度合法域（BRP）。
    pub intensity_valid: RangeInclusive<f32>,
    /// 反射强度 UI 常用滑杆区间。
    pub intensity_ui: RangeInclusive<f32>,
    /// 时域历史权重合法域与 UI 区间。
    pub temporal_weight: RangeInclusive<f32>,
    /// 分辨率除数合法域（1 = 全分辨率，2 = 半分辨率，4 = 1/4 分辨率）。
    pub scale: RangeInclusive<u32>,
}

/// SSR 参数范围常量表。
pub const SSR_PARAM_RANGES: SsrParamRanges = SsrParamRanges {
    steps_valid: 1..=256,
    steps_ui: 8..=256,
    max_distance_valid: 0.1..=200.0,
    max_distance_ui: 1.0..=50.0,
    thickness_valid: 0.0..=5.0,
    thickness_ui: 0.02..=1.0,
    roughness_cutoff: 0.0..=1.0,
    edge_fade_valid: 0.0..=1.0,
    edge_fade_ui: 0.0..=0.5,
    intensity_valid: 0.0..=4.0,
    intensity_ui: 0.0..=2.0,
    temporal_weight: 0.0..=0.995,
    scale: 1..=4,
};

/// 屏幕空间反射设置（BRP `ssr_set` 与 overlay 面板共用同一份）。
#[derive(Clone, Copy, Debug, PartialEq, Resource)]
pub struct ReflectionSettings {
    /// 总开关。默认开；关档时三段全跳（不拷贝、不步进、不合成），画面与纯 IBL 逐字节一致。
    pub enabled: bool,
    /// 步进次数上限（对数步进）。
    pub steps: u32,
    /// 射线最远步进距离（米，世界空间尺度）。
    pub max_distance_m: f32,
    /// 命中厚度容差（米）：射线收敛点与命中像素重建表面点距离超过它即拒掉。
    pub thickness_m: f32,
    /// 粗糙度门控上限：`perceptualRoughness` 超过它的像素不反射（交给 IBL）。
    pub roughness_cutoff: f32,
    /// 屏幕边缘淡出宽度（uv 比例）：边缘处的命中按此线性淡出。
    pub edge_fade: f32,
    /// 反射强度：乘进权重 w（`0..=1`），0 等于关档。
    pub intensity: f32,
    /// 反射图分辨率除数：2 = 半分辨率（默认），1 = 全分辨率，4 = 1/4 分辨率。
    /// 改动会在下一帧触发反射目标重建并清空时域历史。
    pub scale: u32,
    /// 时域累积（SSR 内部历史帧重投影）：每帧抖动步进起点并与上一帧重投影混合。
    pub temporal: bool,
    /// 历史权重（0.98 = 静止时高平滑；相机运动时自动按运动量指数衰减）。
    pub temporal_weight: f32,
}

impl Default for ReflectionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            steps: 96,
            max_distance_m: 24.0,
            thickness_m: 0.35,
            roughness_cutoff: 0.35,
            edge_fade: 0.10,
            intensity: 1.0,
            scale: 2,
            temporal: true,
            temporal_weight: 0.98,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_ranges_are_subsets_of_valid_bounds() {
        let r = &SSR_PARAM_RANGES;
        assert!(r.steps_valid.contains(r.steps_ui.start()));
        assert!(r.steps_valid.contains(r.steps_ui.end()));
        assert!(r.max_distance_valid.contains(r.max_distance_ui.start()));
        assert!(r.max_distance_valid.contains(r.max_distance_ui.end()));
        assert!(r.thickness_valid.contains(r.thickness_ui.start()));
        assert!(r.thickness_valid.contains(r.thickness_ui.end()));
        assert!(r.edge_fade_valid.contains(r.edge_fade_ui.start()));
        assert!(r.edge_fade_valid.contains(r.edge_fade_ui.end()));
        assert!(r.intensity_valid.contains(r.intensity_ui.start()));
        assert!(r.intensity_valid.contains(r.intensity_ui.end()));
    }
}
