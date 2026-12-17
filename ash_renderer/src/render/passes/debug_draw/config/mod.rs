//! 3D 调试线框配置与 CPU 几何构造子模块。

pub(crate) mod emissive_collector;
pub(crate) mod light_gizmo_markers;
pub(crate) mod light_gizmo_settings;
pub(crate) mod light_gizmo_stats;
pub(crate) mod line_builder;

pub use self::emissive_collector::{
    estimate_emissive_power, filter_emissive_by_power, EmissiveAreaLight,
};
pub use self::light_gizmo_markers::{
    project_world_to_logical, LightBadgeHitTarget, LightGizmoKind, LightGizmoMarker,
    LightGizmoMarkerList, LightGizmoScreenHits,
};
pub use self::light_gizmo_settings::LightGizmoSettings;
pub use self::light_gizmo_stats::LightGizmoStats;
pub use self::line_builder::{
    light_tint_srgb, orthonormal_basis, resolve_directional_anchor, DebugLineBuilder,
    DebugLineVertex, DirectionalGizmoDesc, DEBUG_LINE_VERTEX_CAPACITY, DEBUG_LINE_VERTEX_STRIDE,
};
