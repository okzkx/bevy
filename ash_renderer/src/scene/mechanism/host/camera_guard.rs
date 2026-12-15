//! 宿主只保留带 [`CameraOrbit`] 的相机。glTF 等场景内容可带额外相机节点；多相机会让
//! 依赖 `Query::single()` 的帧循环或诊断路径失败。
//!
//! 在 `SpawnScene` 排在 [`SceneSpawnerSystems::WorldInstanceSpawn`] 之后同帧清理，且只移除
//! 相机组件 `(Camera, Camera3d, Projection)` 而保留实体与子节点，避免误杀 glTF 相机节点下的子树。
//! 需要支持多台相机时，必须调整此策略。

use bevy::{
    app::{SceneSpawnerSystems, SpawnScene},
    camera::{Camera, Camera3d, Projection},
    prelude::*,
};

use crate::scene::mechanism::CameraOrbit;

use ash_macros::system;

/// 注册外来相机清理系统。
pub struct AshCameraGuardPlugin;

impl Plugin for AshCameraGuardPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            SpawnScene,
            guard_unique_camera.after(SceneSpawnerSystems::WorldInstanceSpawn),
        );
    }
}

#[system]
fn guard_unique_camera(
    cameras: Query<Entity, (With<Camera>, Without<CameraOrbit>)>,
    mut commands: Commands,
) {
    // 同帧移除外来相机组件，保留节点与子节点（glTF 相机节点下可能挂着网格或空节点）
    for entity in &cameras {
        commands
            .entity(entity)
            .remove::<(Camera, Camera3d, Projection)>();
        info!("相机卫兵：移除外来相机组件 {entity:?}（保留节点与子树，维持宿主唯一相机语义）");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_camera_loses_camera_components_while_keeping_children_and_host_camera() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AshCameraGuardPlugin));

        let host_cam = app
            .world_mut()
            .spawn((
                Camera::default(),
                Projection::default(),
                CameraOrbit::from_pose(Vec3::Z * 5.0, Vec3::ZERO),
            ))
            .id();

        let foreign_cam = app
            .world_mut()
            .spawn((Camera::default(), Camera3d::default(), Projection::default()))
            .id();
        let child_mesh = app
            .world_mut()
            .spawn((Name::new("camera-child"), ChildOf(foreign_cam)))
            .id();

        app.update();

        let world = app.world();
        // 宿主相机完好
        assert!(world.get::<Camera>(host_cam).is_some());
        // 外来相机节点本身及子节点保留，但相机组件已被同帧移除
        assert!(world.get_entity(foreign_cam).is_ok());
        assert!(world.get::<Camera>(foreign_cam).is_none());
        assert!(world.get::<Camera3d>(foreign_cam).is_none());
        assert!(world.get::<Projection>(foreign_cam).is_none());
        assert!(
            world.get_entity(child_mesh).is_ok(),
            "外来相机节点的子树不得被误杀"
        );
    }
}
