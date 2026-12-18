//! 表面缓存设置真源（[`GiSettings`]）与唯一参数范围表（[`GI_PARAM_RANGES`]）。
//!
//! BRP `gi_set` 校验与 egui 面板滑杆共用本文件定义的范围常量，消除跨层漂移。

use std::ops::RangeInclusive;

use super::quality::GiQuality;
use super::volume::SurfaceCacheConfig;

/// 全部可调 GI 参数的唯一合法范围真源（BRP 校验与 egui 控件共用）。
#[derive(Clone, Debug)]
pub struct GiParamRanges {
    pub view_max: u32,
    pub form_max: u32,
    pub normal_source_max: u32,
    pub defrag_waves: RangeInclusive<u32>,
    pub sample_tiers: [u32; 4],
    pub warmup_tiers: [u32; 4],
    pub short_hysteresis: RangeInclusive<f32>,
    pub budget_min: u32,
    pub budget_ui_wan: RangeInclusive<f32>,
    pub emissive_intensity_min: f32,
    pub emissive_intensity_ui: RangeInclusive<f32>,
    pub light_samples: RangeInclusive<u32>,
    pub light_samples_ui: RangeInclusive<u32>,
    pub spatial_radius: RangeInclusive<f32>,
    pub temporal_smoothing: RangeInclusive<f32>,
    pub rotation_stride: RangeInclusive<u32>,
    pub lookup_samples: RangeInclusive<u32>,
    pub denoise_passes: RangeInclusive<u32>,
    pub gi_intensity: RangeInclusive<f32>,
    pub specular_occlusion_strength: RangeInclusive<f32>,
    pub voxel_wire_shrink: RangeInclusive<f32>,
}

/// 全局参数范围真源实例。
pub const GI_PARAM_RANGES: GiParamRanges = GiParamRanges {
    view_max: 16,
    form_max: 2,
    normal_source_max: 1,
    defrag_waves: 0..=16,
    sample_tiers: [1, 2, 4, 8],
    warmup_tiers: [1, 2, 4, 8],
    short_hysteresis: 0.5..=0.99,
    budget_min: 1,
    budget_ui_wan: 0.1..=200.0,
    emissive_intensity_min: 0.0,
    emissive_intensity_ui: 0.0..=8.0,
    light_samples: 1..=1024,
    light_samples_ui: 0..=256,
    spatial_radius: 0.0..=8.0,
    temporal_smoothing: 0.0..=1.0,
    rotation_stride: 1..=8,
    lookup_samples: 1..=16,
    denoise_passes: 0..=4,
    gi_intensity: 0.0..=4.0,
    specular_occlusion_strength: 0.0..=1.0,
    voxel_wire_shrink: 0.0..=0.5,
};

/// 表面缓存设置（宿主真源；egui 面板与 BRP `gi_set` 共写同一资源）。
#[derive(Clone, Copy, bevy::prelude::Resource)]
pub struct GiSettings {
    /// 总开关：关 = 不录 dispatch、不建视图（画面与关 GI 时逐位一致）。
    pub enabled: bool,
    /// 调试视图号（0 关；1..=16 见面板与 BRP 说明）。
    pub view: u32,
    /// 视图形态：0 = 覆盖图；1 = 覆盖图 + 方片；2 = 只方片。
    pub form: u32,
    /// 法线来源：0 = 深度差分平面法线（默认）；1 = G-buffer 着色法线。
    pub normal_source: u32,
    /// 播种开关（false = 只回收不播种）。
    pub seed: bool,
    /// 每帧整理波数（0 = 不整理；每波 512 条）。
    pub defrag_waves: u32,
    /// 估计开关：关 = 不录 estimation dispatch，patch 表只有 IBL 种子。
    pub estimation: bool,
    /// 每 patch 每帧样本档（1/2/4/8）。预算不足时宿主降到下界 1 再写 UBO。
    pub samples: u32,
    /// 预热倍率（1/2/4/8）：`update_count == 0` 且 rank 0 的 patch 一次吃这么多倍样本。
    pub warmup: u32,
    /// 方差引导时域混合的短时滞后（0.5～0.99；越小越跟手、越大越稳）。
    pub short_hysteresis: f32,
    /// 多跳开关：命中点查自己所属 cell 的 patch（读上一帧）。
    pub multi_bounce: bool,
    /// 每帧射线预算（射线数 = 活跃 patch × 样本档 × 每样本射线数）。
    pub budget: u32,
    /// 自发光三角形强度倍数。
    pub emissive_intensity: f32,
    /// 光源侧采样清单长度（每帧从灯位向锥内采样的条数）。
    pub light_samples: u32,
    /// patch 级空间滤波开关（关 = 直拷 estimation 输出）。
    pub spatial_filter: bool,
    /// 切平面采样半径（该 patch 所在级联的体素边长倍数）。
    pub spatial_radius: f32,
    /// patch 级时域后滤波开关（关 = 直拷空间滤波输出）。
    pub temporal_filter: bool,
    /// 时域平滑度 [0,1]。
    pub temporal_smoothing: f32,
    /// 稳态收敛 patch 的最小跨帧轮转分母（1 = 每帧全估；2..8 = 收敛槽按 1/N 均匀轮转，新槽与剧变槽仍每帧必估）。
    pub rotation_stride: u32,
    /// 每 1/4 像素的查表样本数（1..=16）。
    pub lookup_samples: u32,
    /// 1/4 目标去噪遍数（0..=4）。
    pub denoise_passes: u32,
    /// 上采样是否退回纯双线性（A/B 对照；默认双边）。
    pub upsample_bilinear: bool,
    /// SCGI 注入开关：合成 pass 是否用 `scgi_irradiance` 替换 Volume 内不透明像素的 IBL 漫反射。
    pub scgi: bool,
    /// SCGI 漫反射间接光强度倍数（默认 1.0 保持 E=πL 能量守恒；可艺术微调 0..=4）。
    pub gi_intensity: f32,
    /// 合成端间接高光遮蔽开关：开启时按 SCGI/IBL 可见度与粗糙度联合调制 `ibl.specular` 消阴影泛灰。
    pub specular_occlusion: bool,
    /// 间接高光遮蔽强度（0.0 = 关闭 / 1.0 = 全量遮蔽；默认 1.0，使封闭暗室可按真实可见度压低室外晴空高光）。
    pub specular_occlusion_strength: f32,
    /// 画质档位（Low/Medium/High/Ultra/Custom）。
    pub quality: GiQuality,
    /// 新 patch 是否用上一帧 1/4 屏幕辐照度做种子（关 = 只吃 IBL 基线）。
    pub patch_seeding: bool,
    /// 是否真正申请 bounce patch（与 `multi_bounce` 读多跳正交）。
    pub bounce_alloc: bool,
    /// 是否对 `ALPHA_MODE_MASK`（树冠/栅栏）在光线求交阶段执行 candidate alpha test。
    pub mask_alpha_test: bool,
    /// 强制每帧更新（性能测试开关）：开 = 跳过门控冻结与只相机动档，每帧跑全量 world-side + 屏幕链。
    pub force_update: bool,
    /// 按场景世界包围盒对角线自动扩展户外级联覆盖（128 m → 256/512 m）；手动改 `size`/`cascades` 后关闭。
    pub auto_volume: bool,
    /// Volume/池规格（只在关态改；改后重建表）。
    pub config: SurfaceCacheConfig,
    /// 体素格子线框视图开关（与 `view` 正交）。
    pub voxel_wire: bool,
    /// 体素线框只画最细级。
    pub voxel_wire_finest_only: bool,
    /// 体素线框收缩比例（0 = 满格，0.5 = 收到体素中心）。
    pub voxel_wire_shrink: f32,
}

impl Default for GiSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            view: 0,
            form: 0,
            normal_source: 0,
            seed: true,
            defrag_waves: 2,
            estimation: true,
            samples: 2,
            warmup: 2,
            short_hysteresis: 0.85,
            multi_bounce: true,
            budget: 262_144,
            emissive_intensity: 1.0,
            light_samples: 128,
            spatial_filter: true,
            spatial_radius: 1.25,
            temporal_filter: false,
            temporal_smoothing: 0.25,
            rotation_stride: 3,
            lookup_samples: 4,
            denoise_passes: 2,
            upsample_bilinear: false,
            scgi: true,
            gi_intensity: 1.0,
            specular_occlusion: true,
            specular_occlusion_strength: 1.0,
            quality: GiQuality::Medium,
            patch_seeding: true,
            bounce_alloc: true,
            mask_alpha_test: true,
            force_update: false,
            auto_volume: true,
            config: SurfaceCacheConfig::default(),
            voxel_wire: false,
            voxel_wire_finest_only: false,
            voxel_wire_shrink: 0.0,
        }
    }
}

impl GiSettings {
    /// 视图是否要画覆盖图（形态 A）。
    #[must_use]
    pub fn cover_enabled(&self) -> bool {
        self.enabled && self.view > 0 && self.form != 2
    }

    /// 视图是否要画方片（形态 B）。
    #[must_use]
    pub fn markers_enabled(&self) -> bool {
        self.enabled && self.view > 0 && self.form >= 1
    }

    /// 是否要画体素格子线框（与 `cover`/`markers` 正交）。
    #[must_use]
    pub fn voxel_wire_enabled(&self) -> bool {
        self.enabled && self.voxel_wire
    }

    /// 同步档位标签：若非显式 `Custom` 且单项参数与当前档位不符则重算。
    pub fn sync_quality_tag(&mut self) {
        self.quality = GiQuality::of(self);
    }
}
