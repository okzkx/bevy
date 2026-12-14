//! 物理天空：大气散射参数真源（[`SkySettings`]），散射积分在 `shaders/common/sky.wgsl`。
//!
//! - **九段位置**：无独立 GPU pass；参数随帧 UBO 送入 ② IBL 天空捕获与 ⑤ 合成背景分支。
//! - **输入 / 输出**：面板与 BRP `sky_set` 共写 [`SkySettings`]，经 `FrameUniformTable` 写入每帧 UBO。
//! - **关档策略**：`SkySettings::enabled == false` 时背景原样回清屏色、跳过 IBL 捕获（与无天空基线逐位一致）。
//!
//! | 文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片、`SkySettings` 物理参数默认真源与自报追踪 |
//! | `sky_port.rs` | 对外窄控制面（参数校验 / 常量天空自检开关 / `sky_stats`） |

pub mod sky_port;

pub use self::sky_port::{apply_sky_settings, apply_sky_uniform, read_sky_stats};

use bevy::prelude::Resource;

use crate::render::stats::frame_trace::SegmentOutcome;

/// 物理天空参数。海平面约定为世界 `y = 0`，相机海拔取自 `camera_pos.y`。
#[derive(Resource)]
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
    /// 自报本帧天空子行追踪结论。
    #[must_use]
    pub fn trace_outcome(&self, ibl_enabled: bool) -> SegmentOutcome {
        if !self.enabled {
            SegmentOutcome::Disabled("SkySettings.enabled=false")
        } else if !ibl_enabled {
            SegmentOutcome::AutoSkipped("IBL 关（背景回清屏色）")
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
