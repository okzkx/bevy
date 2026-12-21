//! 右上角坐标轴指示器显示开关（由 `ash_scene` 持有，供视口 HUD 与 BRP `axis_gizmo_get/set` 共用）。

use bevy::prelude::*;

/// 坐标轴指示器的显示开关（内存态，不落盘：只影响视口 HUD 绘制，不是渲染管线设置）。
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct AxisGizmoSettings {
    /// 「显示视角方向指示器」（右侧相机盘）：默认开；关掉后相机盘不画，灯盘留原位。
    pub show_camera: bool,
    /// 「显示光方向指示器」（左侧灯盘）：默认开；关掉后灯盘不画，相机盘照旧。
    pub show_light: bool,
}

impl Default for AxisGizmoSettings {
    fn default() -> Self {
        Self {
            show_camera: true,
            show_light: true,
        }
    }
}
