//! 后处理显示链：自动曝光 → Bloom → Tonemap/校色到 LDR → ColorScope 采样 → SMAA 到 swapchain。
//!
//! - **三层归属**：层 1 · 骨架呈现出口（Tonemap / SMAA）+ 层 2 · 皮肤润色（Exposure / Bloom / Grading）+ 调试校验（ColorScope）。
//! - **帧阶段位置**：⑨ 后处理与呈现出口（⑧ Hi-Z 归约之后、`[挂点 PostTonemap]` 之前完成 LDR 与 SMAA 边缘/权重计算）；
//!   ⑩ 呈现出口闭环（neighborhood 写 swapchain 并承接调试叠层与 UI）。
//! - **输入 / 输出**：读 G-buffer HDR 目标与各后处理 UBO；经 LDR 中间图输出到 swapchain 呈现目标。
//! - **关档策略**：Bloom / SMAA / ColorScope 各自关档零 dispatch；非 Lambert 调试模式跳过自动曝光并改绑中性倍数 1；
//!   `tonemap == false` 退化为线性钳位直出。
//!
//! | 目录 / 文件 | 职责 |
//! |---|---|
//! | `config/` | 纯 CPU 参数设置、打包器、预设表、TOD/AutoWB 算法与 `POST_PARAM_RANGES` 唯一真源 |
//! | `resources/` | Bloom / Exposure / ColorGrading / ColorScope / SMAA 的 GPU 目标与全套 10 条管线（零死 `Resource`） |
//! | `passes/` | 子段录制束与整链 `PostChainDraw`（含 `record_neighborhood_with` 闭环） |
//! | `port/` | 5 个强类型零 `serde_json` 控制面（Bloom / Exposure / SMAA / ColorScope / ColorGrading） |
//! | `post_gpu.rs` | `PostStage` / `PostGpu` 自治运行时包（统一 init / `prepare` / resize / `on_submitted`） |

pub mod config;
pub(crate) mod passes;
pub mod port;
pub mod post_gpu;
pub(crate) mod resources;

/// 稳定重出口 `LDR_FORMAT`，供 GI 调试管线复用同一后链 LDR 像素格式。
pub mod smaa {
    pub use super::resources::smaa_targets::LDR_FORMAT;
}

pub use self::config::{
    AutoWbState, BloomSettings, ColorGradingSettings, ColorScopeSettings, ExposureSettings,
    SmaaSettings, TodGradeState, POST_PARAM_RANGES,
};
pub use self::passes::PostChainDraw;
pub use self::post_gpu::{PostGpu, PostPrepareInput, PostPrepared, PostStage};
pub use self::resources::ColorScopeReader;

use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayoutDesc;

pub(crate) const PIPELINES: &[&PipelineDesc] = &[
    &resources::BLOOM_PREFILTER_PIPELINE,
    &resources::BLOOM_DOWN_PIPELINE,
    &resources::BLOOM_UP_PIPELINE,
    &resources::SMAA_EDGE_PIPELINE,
    &resources::SMAA_BLEND_PIPELINE,
    &resources::SMAA_NEIGHBORHOOD_PIPELINE,
    &resources::PRESENT_TONEMAP_PIPELINE,
    &resources::EXPOSURE_MEASURE_PIPELINE,
    &resources::EXPOSURE_ADAPT_PIPELINE,
    &resources::COLOR_SCOPE_PIPELINE,
];
pub(crate) const SET_LAYOUTS: &[&SetLayoutDesc] = &[
    &resources::BLOOM_TEX_SET_DESC,
    &resources::BLOOM_UP_SET_DESC,
    &resources::SMAA_A_SET_DESC,
    &resources::SMAA_B_SET_DESC,
    &resources::EXPOSURE_SET_DESC,
    &resources::EXPOSURE_STATE_SET_DESC,
    &resources::COLOR_SCOPE_SET_DESC,
    &resources::COLOR_GRADING_SET_DESC,
];
