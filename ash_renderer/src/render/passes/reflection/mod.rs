//! 屏幕空间反射（SSR）：合成后 HDR 上的世界空间光线步进 + 时域重投影，命中失败回退 IBL。
//!
//! - **三层归属**：层 2 · 皮肤（核心基础屏幕空间镜面反射）。
//! - **帧阶段位置**：⑥ 主着色与反射后半（延迟合成写完 HDR 之后、`[挂点 PostOpaqueAtmosphere]` 与 ⑦ 透明前向之前），
//!   按 `HDR 拷贝 → 步进/解析 compute → 全分辨率合成` 三步执行。
//! - **输入 / 输出**：读合成后 HDR + G-buffer 采样集 + 帧 UBO + IBL 集；写反射图（rgb = 命中色，a = 权重 w）
//!   并增量回写 HDR（`HDR = hdr_copy + w·(hit − ibl_spec)`）。
//! - **关档策略**：`ReflectionSettings::enabled == false` 或非 Lambert 调试模式时三段全跳过（`None`），
//!   零拷贝零屏障，画面与无 SSR 逐字节一致。
//!
//! | 模块 | 职责 |
//! |---|---|
//! | `config/` | `ReflectionSettings` 与 UI/BRP 共享参数范围真源 `SSR_PARAM_RANGES` |
//! | `resources/` | `ReflectionTargets`（resize/scale 安全清空 + 单次初始化）与四条管线族 |
//! | `passes/` | 零堆分配 `SsrFrameDraw`、`ReflectionFrameDraw` 与帧备料调度 |
//! | `reflection_gpu.rs` | `ReflectionStage` / `ReflectionGpu` 两阶段自治包与 `on_submitted` 历史翻转 |
//! | `port/` | 强类型窄控制面（原子 `ssr_set` / 2D 4×4 `ssr_stats`） |

mod config;
mod passes;
pub mod port;
mod reflection_gpu;
mod resources;

pub use self::config::{ReflectionSettings, SSR_PARAM_RANGES};
pub use self::passes::{
    ReflectionFrameDraw, ReflectionPrepareInput, ReflectionPrepared, ReflectionSubmitted,
};
pub use self::reflection_gpu::{ReflectionGpu, ReflectionStage};
pub(crate) use self::resources::{
    MARCH_SET_DESC, REFLECTION_COMPOSITE_PIPELINE, REFLECTION_COPY_PIPELINE,
    REFLECTION_SAMPLE_SET_DESC, RESOLVE_SET_DESC, SSR_PIPELINE, SSR_RESOLVE_PIPELINE,
};

use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayoutDesc;

pub(crate) const PIPELINES: &[&PipelineDesc] = &[
    &REFLECTION_COPY_PIPELINE,
    &SSR_PIPELINE,
    &SSR_RESOLVE_PIPELINE,
    &REFLECTION_COMPOSITE_PIPELINE,
];
pub(crate) const SET_LAYOUTS: &[&SetLayoutDesc] = &[
    &MARCH_SET_DESC,
    &RESOLVE_SET_DESC,
    &REFLECTION_SAMPLE_SET_DESC,
];
