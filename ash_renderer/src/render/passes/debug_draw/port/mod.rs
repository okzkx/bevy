//! 3D 调试绘制控制面子模块。

mod debug_draw_port;

pub use self::debug_draw_port::{
    apply_light_gizmo_patch, read_light_gizmo_snapshot, LightGizmoPatch, LightGizmoSnapshot,
};
