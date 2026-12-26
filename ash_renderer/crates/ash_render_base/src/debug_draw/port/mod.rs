//! 3D 调试绘制与选中描边控制面子模块。

mod light_gizmo_port;
mod outline_port;

pub use self::light_gizmo_port::{
    apply_light_gizmo_patch, read_light_gizmo_snapshot, LightGizmoPatch, LightGizmoSnapshot,
};
pub use self::outline_port::{
    apply_outline_patch, read_outline_snapshot, OutlinePatch, OutlineSnapshot,
};
pub use super::config::{
    project_world_to_logical, OUTLINE_OCCLUDED_ALPHA_RANGE, OUTLINE_WIDTH_RANGE,
};
