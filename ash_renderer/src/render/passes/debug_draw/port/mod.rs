//! 3D 调试绘制与选中描边控制面子模块。

mod debug_draw_port;

pub use self::debug_draw_port::{
    apply_light_gizmo_patch, apply_outline_patch, read_light_gizmo_snapshot, read_outline_snapshot,
    LightGizmoPatch, LightGizmoSnapshot, OutlinePatch, OutlineSnapshot,
};
pub use super::config::{
    project_world_to_logical, OUTLINE_OCCLUDED_ALPHA_RANGE, OUTLINE_WIDTH_RANGE,
};
