//! 相机与交互控制插件组：检视/漫游双模式相机、虚拟鼠标、点选与聚焦、日光拖拽旋转。

use bevy::prelude::*;

use crate::mechanism::{AshCameraControlPlugin, AshLightControlPlugin, AxisGizmoSettings};

/// 相机、指针交互与日光方向控制组合插件。
pub struct SceneInteractionPlugin;

impl Plugin for SceneInteractionPlugin {
    fn build(&self, app: &mut App) {
        app
            // 视口右上角相机/光方向坐标盘显示开关（供视口 HUD 与 BRP 共用）
            .init_resource::<AxisGizmoSettings>()
            // 检视/漫游双模式相机、输入仲裁、虚拟鼠标与左键点选/聚焦请求
            .add_plugins(AshCameraControlPlugin)
            // 中键拖拽旋转带 SunOrbit 的主方向光方位与仰角
            .add_plugins(AshLightControlPlugin);
    }
}
