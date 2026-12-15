//! 程序化天空物理参数真源（[`SkySettings`]）与参数范围真源（[`SKY_PARAM_RANGES`]）。

use std::ops::RangeInclusive;

use bevy::prelude::Resource;

use crate::render::stats::frame_trace::SegmentOutcome;

/// 物理天空参数范围唯一真源：BRP 端口校验与调试面板滑杆共读，杜绝双份硬编码漂移。
pub struct SkyParamRanges {
    /// 太阳角半径物理上界（弧度，π/2）：再大就没有"圆盘"语义。
    pub sun_radius_max_rad: f32,
    /// 米氏各向异性开区间上界（合法域为 `(-g_abs_max, g_abs_max)`）。
    pub mie_anisotropy_open_abs_max: f32,
    /// UI：天空亮度倍数滑杆范围。
    pub intensity_ui: RangeInclusive<f32>,
    /// UI：瑞利散射系数显示范围（×1e-6 /m）。
    pub rayleigh_scaled_ui: RangeInclusive<f32>,
    /// UI：瑞利标高滑杆范围（m）。
    pub rayleigh_scale_height_ui: RangeInclusive<f32>,
    /// UI：米氏散射系数显示范围（×1e-6 /m）。
    pub mie_scaled_ui: RangeInclusive<f32>,
    /// UI：米氏标高滑杆范围（m）。
    pub mie_scale_height_ui: RangeInclusive<f32>,
    /// UI：米氏各向异性滑杆范围。
    pub mie_anisotropy_ui: RangeInclusive<f32>,
    /// UI：臭氧吸收系数显示范围（×1e-6 /m）。
    pub ozone_scaled_ui: RangeInclusive<f32>,
    /// UI：臭氧层中心高度滑杆范围（m）。
    pub ozone_center_ui: RangeInclusive<f32>,
    /// UI：臭氧层全宽滑杆范围（m）。
    pub ozone_width_ui: RangeInclusive<f32>,
    /// UI：大气壳厚度滑杆范围（m）。
    pub atmosphere_height_ui: RangeInclusive<f32>,
    /// UI：太阳圆盘角半径滑杆范围（角度制）。
    pub sun_radius_deg_ui: RangeInclusive<f32>,
    /// UI：太阳圆盘增益滑杆范围。
    pub sun_gain_ui: RangeInclusive<f32>,
}

/// 程序化天空参数范围常量表。
pub const SKY_PARAM_RANGES: SkyParamRanges = SkyParamRanges {
    sun_radius_max_rad: std::f32::consts::FRAC_PI_2,
    mie_anisotropy_open_abs_max: 1.0,
    intensity_ui: 0.0..=10.0,
    rayleigh_scaled_ui: 0.0..=100.0,
    rayleigh_scale_height_ui: 500.0..=20_000.0,
    mie_scaled_ui: 0.0..=100.0,
    mie_scale_height_ui: 100.0..=10_000.0,
    mie_anisotropy_ui: -0.9..=0.95,
    ozone_scaled_ui: 0.0..=5.0,
    ozone_center_ui: 0.0..=60_000.0,
    ozone_width_ui: 1_000.0..=40_000.0,
    atmosphere_height_ui: 1_000.0..=120_000.0,
    sun_radius_deg_ui: 0.05..=5.0,
    sun_gain_ui: 0.0..=10.0,
};

/// 物理天空参数。海平面约定为世界 `y = 0`，相机海拔取自 `camera_pos.y`。
#[derive(Clone, Copy, Debug, PartialEq, Resource)]
pub struct SkySettings {
    /// 天空开关：关 = 背景原样回清屏色（与无天空基线逐位一致）。
    pub enabled: bool,
    /// 天空整体亮度倍数。**标定旋钮**：2 万 lux 输入的物理天空比旧渐变压暗数倍，
    /// 默认值按现有后链（EXPOSURE + ACES）标到同一显示区间，不是物理量。
    pub intensity: f32,
    /// 行星半径（米）。
    pub planet_radius: f32,
    /// 大气壳厚度（米）：HDRP 取 `8000 / 0.144765 ≈ 55_266`（密度衰减到千分之一）。
    pub atmosphere_height: f32,
    /// 海平面瑞利散射系数（RGB，1/米；纯散射）。
    pub rayleigh_scattering: [f32; 3],
    /// 瑞利标高（米）。
    pub rayleigh_scale_height: f32,
    /// 海平面米氏散射系数（1/米；纯散射，灰）。
    pub mie_scattering: f32,
    /// 米氏标高（米）。
    pub mie_scale_height: f32,
    /// 米氏各向异性 g（0 = 各向同性，越接近 1 前向峰越窄）。
    pub mie_anisotropy: f32,
    /// 臭氧吸收系数（RGB，1/米）。
    pub ozone_absorption: [f32; 3],
    /// 臭氧层中心高度（米）。
    pub ozone_center: f32,
    /// 臭氧层全宽（米，三角剖面：中心最厚、两侧为零）。
    pub ozone_width: f32,
    /// 行星地面反照率（RGB，Lambert）。
    pub ground_albedo: [f32; 3],
    /// 太阳圆盘增益（乘方向光颜色）。
    pub sun_gain: f32,
    /// 太阳圆盘角半径（弧度）。
    pub sun_radius: f32,
    /// 常量天空开关（自检专用）：开 = `sky_radiance` 直接返回
    /// [`Self::uniform_radiance`]，忽略大气/太阳与 `intensity`。
    /// 生产路径恒关；只由 BRP `sky_uniform` 写。
    pub uniform_enabled: bool,
    /// 常量天空辐亮度（线性、pre-exposure 域）。`E(n) = π·L` 是 SH-L2 的解析锚点。
    pub uniform_radiance: [f32; 3],
}

impl SkySettings {
    /// 自报本帧天空子行追踪结论（与 `gbuffer_composite.wgsl` 背景分支逐位一致）。
    ///
    /// 天空是 IBL 的**上游**：天空背景绘制只看 `self.enabled` 与是否处于正常着色模式，
    /// 不受 `IblSettings.enabled` 影响（关闭 IBL 仅停环境光烘焙，可见天空照常绘制）。
    #[must_use]
    pub fn trace_outcome(&self, shading_mode: bool) -> SegmentOutcome {
        if !self.enabled {
            SegmentOutcome::Disabled("SkySettings.enabled=false")
        } else if !shading_mode {
            SegmentOutcome::AutoSkipped("调试视图（背景回清屏色）")
        } else {
            SegmentOutcome::Recorded
        }
    }
}

impl Default for SkySettings {
    fn default() -> Self {
        // HDRP Earth 默认：瑞利 5.8/13.5/33.1e-6 @680/550/440nm、标高 8000；
        // 米氏 10e-6、标高 1200、g 0.8；臭氧 0.65/1.88/0.08e-6，20–40 km。
        // 两处偏离 HDRP 默认：intensity 见字段注释；地面反照率取偏暗中性暖灰（与 HDRP
        // 0.12/0.10/0.09 及 Unity Skybox/Procedural 默认明度同级，避免地面反压过地平线天空）。
        Self {
            enabled: true,
            intensity: 2.0,
            planet_radius: 6.3781e6,
            atmosphere_height: 55_266.0,
            rayleigh_scattering: [5.8e-6, 13.5e-6, 33.1e-6],
            rayleigh_scale_height: 8000.0,
            mie_scattering: 10e-6,
            mie_scale_height: 1200.0,
            mie_anisotropy: 0.8,
            ozone_absorption: [0.65e-6, 1.88e-6, 0.08e-6],
            ozone_center: 30_000.0,
            ozone_width: 20_000.0,
            ground_albedo: [0.11, 0.105, 0.10],
            sun_gain: 1.5,
            sun_radius: 0.01,
            uniform_enabled: false,
            uniform_radiance: [0.0; 3],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sky_trace_outcome_matches_composite_background_conditions() {
        let mut sky = SkySettings::default();
        assert_eq!(sky.trace_outcome(true), SegmentOutcome::Recorded);
        assert_eq!(
            sky.trace_outcome(false),
            SegmentOutcome::AutoSkipped("调试视图（背景回清屏色）")
        );

        sky.enabled = false;
        assert_eq!(
            sky.trace_outcome(true),
            SegmentOutcome::Disabled("SkySettings.enabled=false")
        );
        assert_eq!(
            sky.trace_outcome(false),
            SegmentOutcome::Disabled("SkySettings.enabled=false")
        );
    }
}
