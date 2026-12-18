//! 环境光照（IBL）：物理天空 → 环境 cubemap → SH-L2 / GlobalProbe 漫反射 + GGX 预滤波高光。
//!
//! - **三层归属**：层 2 · 皮肤（核心基础环境光照上游）。
//! - **帧阶段位置**：② 前置计算烘焙（仅脏帧录捕获/投影/预滤波；DFG LUT 仅首次生成）；⑥ 主着色合成与 ⑦ 透明前向恒绑采样集。
//! - **输入 / 输出**：读帧 UBO（含天空参数与太阳方向）；写进程级环境 cubemap、SH-L2 系数、GlobalProbe 16 桶与 DFG LUT。
//! - **关档策略**：`IblSettings::enabled == false` 时不录烘焙链（零 dispatch），合成与透明回到
//!   `albedo · ambient_color`，与无 IBL 基线逐位一致；描述符集仍恒绑合法占位。
//!
//! | 模块 | 职责 |
//! |---|---|
//! | `config/` | `IblSettings`、`IBL_PARAM_RANGES` 与 `IblBakePlan` / 穷尽 `sky_hash` 烘焙规划 |
//! | `resources/` | 描述符集布局/池（RAII）、进程级 cubemap/DFG/SH/GlobalProbe 目标与单次 6-layer 回读 |
//! | `passes/` | 七条内部 compute 管线（非 `Option`）与 `IblBakePass`（`PreCompute`） |
//! | `ibl_gpu.rs` | 两阶段初始化（`IblStage` → `IblGpu`）、字段 Drop 序保析构与 `on_submitted` |
//! | `ibl_feature.rs` | `IblFeature`（`FeatureTier::Skin` 独立渲染功能管家） |
//! | `port/` | 对外强类型窄控制面（原子 `ibl_set` / `ibl_stats` / `ibl_census`） |

mod config;
mod ibl_feature;
mod ibl_gpu;
mod passes;
pub mod port;
mod resources;

pub use self::config::{IblSettings, IBL_MODE_PROBE16, IBL_MODE_SH_L2, IBL_PARAM_RANGES};
pub use self::ibl_feature::{IblFeature, IBL_FEATURE_ID};
pub use self::ibl_gpu::IblStage;
pub(crate) use self::passes::{
    BRDF_LUT_PIPELINE, GLOBAL_PROBE_PIPELINE, PREFILTER_PIPELINE, SH_CHECK_PIPELINE,
    SH_PROJECT_PIPELINE, SH_REDUCE_PIPELINE, SKY_CAPTURE_PIPELINE,
};
pub(crate) use self::resources::{
    IBL_CAPTURE_SET_DESC, IBL_DFG_SET_DESC, IBL_GLOBAL_PROBE_SET_DESC, IBL_PREFILTER_SET_DESC,
    IBL_SET_DESC, IBL_SH_CHECK_SET_DESC, IBL_SH_PROJECT_SET_DESC, IBL_SH_REDUCE_SET_DESC,
};

use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayoutDesc;

pub(crate) const PIPELINES: &[&PipelineDesc] = &[
    &SKY_CAPTURE_PIPELINE,
    &SH_PROJECT_PIPELINE,
    &SH_REDUCE_PIPELINE,
    &SH_CHECK_PIPELINE,
    &GLOBAL_PROBE_PIPELINE,
    &PREFILTER_PIPELINE,
    &BRDF_LUT_PIPELINE,
];
pub(crate) const SET_LAYOUTS: &[&SetLayoutDesc] = &[
    &IBL_CAPTURE_SET_DESC,
    &IBL_SH_PROJECT_SET_DESC,
    &IBL_SH_REDUCE_SET_DESC,
    &IBL_SH_CHECK_SET_DESC,
    &IBL_GLOBAL_PROBE_SET_DESC,
    &IBL_PREFILTER_SET_DESC,
    &IBL_DFG_SET_DESC,
    &IBL_SET_DESC,
];
