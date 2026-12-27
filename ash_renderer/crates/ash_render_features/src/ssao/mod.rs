//! 屏幕空间环境光遮蔽（SSAO）——半分辨率 SSAO + 深度感知双边上采样。
//!
//! - **三层归属**：层 2 · 特性层（核心基础环境光接触遮蔽）。
//! - **帧阶段位置**：⑤ 屏幕前光照（SCGI 之后、屏幕阴影遮罩与 ⑥ 主着色合成之前）；AO 只乘环境项（IBL 漫反射 +
//!   常量 ambient），不乘直射、不乘 SCGI 替换项。
//! - **输入 / 输出**：读帧 UBO + G-buffer 采样集；写半分辨率 / 全分辨率 `R32_SFLOAT` AO 图，
//!   合成 pass 第 7 集经 `SSAO_SAMPLE_SET_DESC` 采样全分辨率 AO。
//! - **关档策略**：`SsaoSettings::enabled == false` 时不录任何 dispatch 与屏障，合成改绑 1×1
//!   白 dummy（值 1.0），管线布局恒定且画面逐字节等价。
//!
//! | 模块 | 职责 |
//! |---|---|
//! | `config/` | `SsaoSettings`、`SSAO_PARAM_RANGES` 与原子补丁校验 |
//! | `resources/` | `SsaoTargets`（复用 `ColorTarget` + `one_shot_image`）与两条 compute 管线 |
//! | `passes/` | `SsaoFrameDraw`、`SsaoPass`（`PreLighting`）与帧备料调度 |
//! | `ssao_gpu.rs` | `SsaoStage` / `SsaoGpu` 两阶段目标与管线装配 |
//! | `ssao_feature.rs` | `SsaoFeature`（`FeatureTier::Feature` 独立渲染功能管家） |
//! | `port/` | 对外强类型窄控制面（设置写 / 带槽位与新鲜度守卫的统计与导出） |

mod config;
mod passes;
pub mod port;
mod resources;
mod ssao_feature;
mod ssao_gpu;

pub use self::config::{SsaoSettings, SSAO_PARAM_RANGES};
pub use self::ssao_feature::{SsaoFeature, SSAO_FEATURE_ID};
pub use self::ssao_gpu::SsaoStage;
pub(crate) use self::resources::{
    SSAO_DENOISE_PIPELINE, SSAO_PIPELINE, SSAO_SAMPLE_SET_DESC, SSAO_STORAGE_SET_DESC,
    SSAO_UPSAMPLE_PIPELINE,
};

use ash_render_core::core::binding::pipeline_layout::PipelineDesc;
use ash_render_core::core::binding::set_layout::SetLayoutDesc;

pub const PIPELINES: &[&PipelineDesc] =
    &[&SSAO_PIPELINE, &SSAO_DENOISE_PIPELINE, &SSAO_UPSAMPLE_PIPELINE];
pub const SET_LAYOUTS: &[&SetLayoutDesc] =
    &[&SSAO_STORAGE_SET_DESC, &SSAO_SAMPLE_SET_DESC];
