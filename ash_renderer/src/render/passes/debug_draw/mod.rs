//! 3D 调试绘制功能包：显示域 3D 调试线框（前景实亮 + 被挡半透）与光源 Gizmo 配置/统计/控制面。

pub(crate) mod config;
pub(crate) mod debug_draw_gpu;
pub(crate) mod passes;
pub mod port;
pub(crate) mod resources;

pub use self::config::{
    light_tint_srgb, orthonormal_basis, resolve_directional_anchor, DebugLineBuilder,
    DebugLineVertex, DirectionalGizmoDesc, LightGizmoSettings, LightGizmoStats,
    DEBUG_LINE_VERTEX_CAPACITY,
};
pub use self::debug_draw_gpu::DebugDrawGpu;
pub use self::passes::DebugLineDraw;
pub(crate) use self::passes::DEBUG_LINE_PIPELINE;
