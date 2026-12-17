//! 表面缓存全局光照（SCGI）：四层分层架构（配置 → 资源 → 执行 → 控制面）。
//!
//! - **九段位置**：④.5（G-buffer 转只读之后、④.6 SSAO 与 ⑤ 合成之前）；调试视图挂 ⑧（SMAA 前 LDR 目标上）。
//! - **关档策略**：`GiSettings::enabled == false` 时不录任何 dispatch 与调试视图，合成回 IBL 基线；
//!   静态收敛冻结帧跳过重算并继续读取最近写入帧槽的持久化全分辨率辐照度图。
//!
//! | 目录/文件 | 职责 |
//! |---|---|
//! | `config/` | 设置真源与唯一范围表、四档画质画像、门控状态机、级联体积几何 |
//! | `resources/` | 类型化 UBO/表解码、DEVICE_LOCAL 常驻表、双缓冲 SCGI 屏幕目标、管线配方 |
//! | `passes/` | 按帧内顺序拆分的 6 组独立 pass 录制束 + 统一帧调度编排 `scheduler` |
//! | `port/` | 对外控制面（`gi_set` / `gi_stats` / `scgi_stats` / `scgi_low_probe` / `gi_census` / `gi_estimate_probe`） |
//! | `gi_gpu.rs` | `GiStage` / `GiGpu` 自治 GPU 运行时包 |

pub mod config;
#[cfg(test)]
mod contract_tests;
pub mod gi_gpu;
pub mod passes;
pub mod port;
pub mod resources;

pub use self::config::{GiQuality, GiSettings, GI_PARAM_RANGES};
pub use self::gi_gpu::{GiGpu, GiStage, GiUiSnapshot};
pub use self::passes::{
    GiEmissiveIncrement, GiFrameDraw, GiFrameState, GiPrepareContext, GiPreparedFrame,
};

use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayoutDesc;

pub(crate) const PIPELINES: &[&PipelineDesc] = &[
    &resources::SCROLLING_PIPELINE,
    &resources::EVICTION_PIPELINE,
    &resources::DEFRAG_PIPELINE,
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
pub(crate) const SET_LAYOUTS: &[&SetLayoutDesc] = &[
    &resources::GI_SET_DESC,
    &resources::SCGI_TARGET_SET_DESC,
    &resources::SCGI_SAMPLE_SET_DESC,
];
