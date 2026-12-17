//! 级联方向光阴影（Shadow v2）：四层分层架构（配置 → 资源 → 执行 → 控制面）。
//!
//! - **三层归属**：层 2 · 皮肤（核心基础直接光软阴影与屏幕阴影遮罩）。
//! - **帧阶段位置**：② `shadow_build`（组装阴影间接命令）；③ 阴影深度 `shadow_depth`（按脏级联渲染深度图）；
//!   ⑤ 屏幕前光照 `screen_shadow`（全屏屏幕阴影遮罩与可选去噪，在 SSAO 之后、⑥ 合成之前）。
//! - **输入 / 输出**：读实例表 + 网格池 + 级联 UBO（及可选光追场景集）；写四级联深度图与屏幕阴影遮罩，经恒绑采样集供 ⑥ 合成与 ⑦ 透明消费。
//! - **关档策略**：`ShadowSettings::enabled == false` 或空场时跳过命令组装、深度渲染与屏幕遮罩，已完成首次布局初始化后零屏障零写入，着色器内阴影因子恒 1.0。
//!
//! | 目录/文件 | 职责 |
//! |---|---|
//! | `config/` | 设置唯一真源与范围表、四档画质画像、四级联光空间拟合 |
//! | `resources/` | 类型化 UBO 打包/解码、`DEVICE_LOCAL` 缓冲与紧凑 MASK 命令环、深度图目标与描述符集 |
//! | `passes/` | 命令组装 compute、深度光栅化管线、脏级联布局调度与录制束 |
//! | `port/` | 对外窄控制面（`shadow_set` / `shadow_compact_set` / `shadow_stats`） |
//! | `shadow_gpu.rs` | `ShadowStage` / `ShadowGpu` 运行时自治包 |

pub mod config;
pub mod passes;
pub mod port;
pub mod resources;
pub mod shadow_gpu;

pub use self::config::{
    cascade_matrices, ShadowBackend, ShadowCascadeInput, ShadowCascades, ShadowDebugMode,
    ShadowQuality, ShadowSettings, SHADOW_PARAM_RANGES,
};
pub use self::passes::{
    ScreenShadowDraw, ScreenShadowRtBindings, ShadowBuildParams, ShadowFrameDraw, ShadowPasses,
    ShadowScheduleInput, ShadowWriteDraw,
};
pub use self::resources::{
    pack_shadow_uniforms, ShadowUniformsData, MAX_MASK_CASCADES, SHADOW_FLAG_PCSS,
    SHADOW_FLAG_RT_BACKEND, SHADOW_FLAG_SMOOTH_BLEND, SHADOW_FLAG_TRANSPARENT,
};
pub use self::shadow_gpu::{ShadowGpu, ShadowStage, ShadowUiSnapshot};

use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayoutDesc;

pub(crate) const PIPELINES: &[&PipelineDesc] = &[
    &passes::SHADOW_WRITE_PIPELINE,
    &passes::SHADOW_WRITE_MASK_PIPELINE,
    &passes::SCREEN_SHADOW_PIPELINE,
    &passes::SCREEN_SHADOW_RT_PIPELINE,
    &passes::SHADOW_DENOISE_PIPELINE,
    &passes::SHADOW_BUILD_PIPELINE,
];
pub(crate) const SET_LAYOUTS: &[&SetLayoutDesc] =
    &[&resources::SHADOW_SET_DESC, &resources::SHADOW_MASK_SET_DESC];
