//! 场景层对外聚合插件组：把 12 个细粒度场景机制插件按职责收拢为 3 组，供宿主入口
//! `main.rs` 清晰装配，不改变任何既有系统调度顺序与资源初始化语义。

mod scene_asset_streaming_plugin;
mod scene_host_entry_plugin;
mod scene_interaction_plugin;

pub use scene_asset_streaming_plugin::SceneAssetStreamingPlugin;
pub use scene_host_entry_plugin::SceneHostEntryPlugin;
pub use scene_interaction_plugin::SceneInteractionPlugin;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{
        AssetInvalidations, AssetReadiness, AssetRetirements, CameraInputArbiter, InstanceLedger,
        PointerCapture, ResidencySettings, SelectedEntity, WorkloadSettings,
    };
    use bevy::prelude::*;

    #[test]
    fn grouped_scene_plugins_register_core_resources_without_conflict() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            SceneHostEntryPlugin,
            SceneInteractionPlugin,
            SceneAssetStreamingPlugin,
        ));

        let world = app.world();
        assert!(world.contains_resource::<WorkloadSettings>());
        assert!(world.contains_resource::<PointerCapture>());
        assert!(world.contains_resource::<CameraInputArbiter>());
        assert!(world.contains_resource::<SelectedEntity>());
        assert!(world.contains_resource::<InstanceLedger>());
        assert!(world.contains_resource::<AssetInvalidations>());
        assert!(world.contains_resource::<AssetRetirements>());
        assert!(world.contains_resource::<AssetReadiness>());
        assert!(world.contains_resource::<ResidencySettings>());
    }
}
