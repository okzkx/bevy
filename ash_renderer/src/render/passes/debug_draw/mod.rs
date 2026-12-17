//! 3D 调试绘制与选中描边功能包：显示域 3D 调试线框（前景实亮 + 被挡半透）、光源 Gizmo 与
//! 按需单通道剪影外轮廓通道。

pub(crate) mod config;
pub(crate) mod debug_draw_gpu;
pub(crate) mod passes;
pub mod port;
pub(crate) mod resources;

pub use self::config::{
    estimate_emissive_power, filter_emissive_by_power, light_tint_srgb, orthonormal_basis,
    project_world_to_logical, resolve_directional_anchor, DebugLineBuilder, DebugLineVertex,
    DirectionalGizmoDesc, EmissiveAreaLight, LightBadgeHitTarget, LightGizmoKind, LightGizmoMarker,
    LightGizmoMarkerList, LightGizmoScreenHits, LightGizmoSettings, LightGizmoStats,
    OutlinePrimitiveDraw, OutlineSettings, OutlineStats, DEBUG_LINE_VERTEX_CAPACITY,
    OUTLINE_OCCLUDED_ALPHA_RANGE, OUTLINE_WIDTH_RANGE,
};
pub use self::debug_draw_gpu::{DebugDrawGpu, DebugDrawStage};
pub use self::passes::{compute_outline_scissor, DebugLineDraw, OutlineFrameDraw};
pub(crate) use self::passes::{
    DEBUG_LINE_PIPELINE, OUTLINE_COMPOSITE_PIPELINE, OUTLINE_MASK_PIPELINE,
};
pub(crate) use self::resources::OUTLINE_MASK_SET_DESC;
