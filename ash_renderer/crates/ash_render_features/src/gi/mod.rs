//! 表面缓存全局光照（SCGI）：四层分层架构（配置 → 资源 → 执行 → 控制面）。
//!
//! - **三层归属**：层 2 · 特性层（核心基础漫反射全局光照与高光遮蔽）。
//! - **帧阶段位置**：⑤ 屏幕前光照（`[挂点 PreLighting]` 之后、SSAO 与 ⑥ 合成之前）；调试视图挂 ⑨ 后处理 LDR 目标上。
//! - **输入 / 输出**：读帧 UBO + G-buffer 采样集 + IBL 集 + 光源分簇集 + 可选光追场景集；维护体素表面缓存表并写全分辨率 SCGI 辐照度图供 ⑥ 合成采样。
//! - **关档策略**：`GiSettings::enabled == false` 时不录任何 dispatch 与调试视图，合成回 IBL 基线；
//!   静态收敛冻结帧跳过重算并继续读取最近写入帧槽的持久化全分辨率辐照度图。
//!
//! | 目录/文件 | 职责 |
//! |---|---|
//! | `config/` | 设置真源与唯一范围表、四档画质画像、门控状态机、级联体积几何 |
//! | `resources/` | 类型化 UBO/表解码、DEVICE_LOCAL 常驻表、双缓冲 SCGI 屏幕目标、管线配方 |
//! | `passes/` | 按帧内顺序拆分的 6 组独立 pass 录制束 + 统一帧调度编排 `scheduler` + 两枚独立渲染通道 |
//! | `port/` | 对外控制面（`gi_set` / `gi_stats` / `scgi_stats` / `scgi_low_probe` / `gi_census` / `gi_estimate_probe` / `ui_snapshot` / `camera_sky_openness`） |
//! | `gi_gpu.rs` | `GiStage` / `GiGpu` 两阶段目标与管线装配 |
//! | `gi_feature.rs` | `GiFeature`（`FeatureTier::Feature` 两通道独立渲染功能管家） |

pub(crate) mod config;
#[cfg(test)]
mod contract_tests;
mod gi_feature;
pub(crate) mod gi_gpu;
pub(crate) mod passes;
pub mod port;
pub(crate) mod resources;

pub use self::config::{GiQuality, GiSettings, GI_PARAM_RANGES};
pub use self::gi_feature::{GiFeature, GI_FEATURE_ID};
pub use self::gi_gpu::GiStage;
pub use self::port::GiUiSnapshot;
pub use self::resources::SurfaceCacheTable;

use ash_render_core::core::binding::pipeline_layout::PipelineDesc;
use ash_render_core::core::binding::set_layout::SetLayoutDesc;

pub const PIPELINES: &[&PipelineDesc] = &[
    &resources::SCROLLING_PIPELINE,
    &resources::EVICTION_PIPELINE,
    &resources::DEFRAG_PIPELINE,
    &resources::FLAT_NORMAL_RESOLVE_PIPELINE,
    &resources::PATCH_ALLOC_PIPELINE,
    &resources::PATCH_VIEW_PIPELINE,
    &resources::PATCH_MARKER_PIPELINE,
    &resources::VOXEL_WIRE_PIPELINE,
    &resources::ESTIMATION_PIPELINE,
    &resources::LIGHT_SAMPLING_PIPELINE,
    &resources::EMISSIVE_PLAN_PIPELINE,
    &resources::EMISSIVE_BUILD_PIPELINE,
    &resources::EMISSIVE_CDF_BLOCK_SCAN_PIPELINE,
    &resources::EMISSIVE_CDF_SCAN_BLOCKS_PIPELINE,
    &resources::EMISSIVE_CDF_ADD_BLOCKS_PIPELINE,
    &resources::BOUNCE_ALLOC_PIPELINE,
    &resources::SPATIAL_FILTER_PIPELINE,
    &resources::TEMPORAL_FILTER_PIPELINE,
    &resources::SCREEN_GUIDE_PIPELINE,
    &resources::SCREEN_GATHER_PIPELINE,
    &resources::SCREEN_TEMPORAL_PIPELINE,
    &resources::DENOISE_PIPELINE,
    &resources::UPSAMPLE_PIPELINE,
];
pub const SET_LAYOUTS: &[&SetLayoutDesc] = &[
    &resources::GI_SET_DESC,
    &resources::SCGI_TARGET_SET_DESC,
    &resources::SCGI_SAMPLE_SET_DESC,
];
