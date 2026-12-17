//! 3D 调试绘制与选中描边功能包：显示域 3D 调试线框（前景实亮 + 被挡半透）、光源 Gizmo 与
//! 按需单通道剪影外轮廓通道。
//!
//! - **三层归属**：末段调试工具壳（不污染骨架与皮肤核心渲染主链）。
//! - **帧阶段位置**：⑩ 调试叠层与界面（`[挂点 PostTonemap]` 与 neighborhood 呈现出口之后、Egui UI 之前，直接叠画到显示域 swapchain）。
//! - **输入 / 输出**：读主网格池/实例表/只读场景深度；按需写单通道选中剪影掩码，再以硬件 Scissor 与 3D 线框叠画进 swapchain。
//! - **关档策略**：未选中物体或描边开关关闭时零掩码分配、零绘制；无可见调试线时跳过顶点环写入与 draw。

pub(crate) mod config;
pub(crate) mod debug_draw_gpu;
pub(crate) mod passes;
pub mod port;
pub(crate) mod resources;

pub use self::config::{
    estimate_emissive_power, filter_emissive_by_power, light_tint_srgb, resolve_directional_anchor,
    DebugLineBuilder, DebugLineVertex, DirectionalGizmoDesc, EmissiveAreaLight,
    LightBadgeHitTarget, LightGizmoKind, LightGizmoMarker, LightGizmoMarkerList,
    LightGizmoScreenHits, LightGizmoSettings, LightGizmoStats, OutlinePrimitiveDraw,
    OutlineSettings, OutlineStats,
};
pub use self::debug_draw_gpu::{DebugDrawGpu, DebugDrawStage};
pub use self::passes::{compute_outline_scissor, DebugLineDraw, OutlineFrameDraw};
pub(crate) use self::passes::{
    DEBUG_LINE_PIPELINE, OUTLINE_COMPOSITE_PIPELINE, OUTLINE_MASK_PIPELINE,
};
pub(crate) use self::resources::OUTLINE_MASK_SET_DESC;

use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayoutDesc;

pub(crate) const PIPELINES: &[&PipelineDesc] = &[
    &DEBUG_LINE_PIPELINE,
    &OUTLINE_MASK_PIPELINE,
    &OUTLINE_COMPOSITE_PIPELINE,
];
pub(crate) const SET_LAYOUTS: &[&SetLayoutDesc] = &[&OUTLINE_MASK_SET_DESC];
