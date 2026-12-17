//! 3D 调试绘制功能包：显示域 3D 调试线框（前景实亮 + 被挡半透）与光源 Gizmo 配置/统计/控制面。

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
    DEBUG_LINE_VERTEX_CAPACITY,
};
pub use self::debug_draw_gpu::DebugDrawGpu;
pub use self::passes::DebugLineDraw;
pub(crate) use self::passes::DEBUG_LINE_PIPELINE;
