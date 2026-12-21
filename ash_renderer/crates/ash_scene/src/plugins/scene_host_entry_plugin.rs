//! 场景进场与宿主补位插件组：材质缝接线、相机宽高比与唯一相机卫兵、可见性豁免、
//! 默认场景进场（含流式 glTF）与压测变更负载。

use bevy::prelude::*;

use crate::{
    content::SceneEntryPlugin,
    mechanism::{
        add_scene_tree_cache, AshCameraAspectPlugin, AshCameraGuardPlugin, AshMaterialHookPlugin,
        AshVisibilityExemptPlugin, AshWorkloadPlugin, TextureThumbnailCache,
    },
};

/// 场景进场与宿主补位组合插件。
pub struct SceneHostEntryPlugin;

impl Plugin for SceneHostEntryPlugin {
    fn build(&self, app: &mut App) {
        add_scene_tree_cache(app);
        app.init_resource::<TextureThumbnailCache>();
        app
            // 禁 PbrPlugin 后的材质容器与 glTF 材质钩子接线
            .add_plugins(AshMaterialHookPlugin)
            // 随窗口缩放同步透视相机宽高比
            .add_plugins(AshCameraAspectPlugin)
            // 剥离外部场景导入自带的额外相机组件，保留宿主唯一相机
            .add_plugins(AshCameraGuardPlugin)
            // 移除不被自研渲染器消费的 Bevy 可见性三件套，省每帧传播开销
            .add_plugins(AshVisibilityExemptPlugin)
            // 按 --scene 加载默认场景（含流式 glTF）、生成主相机与灯光并核验到货
            .add_plugins(SceneEntryPlugin)
            // 远程开关控制的每帧动态变换压测负载，默认关闭
            .add_plugins(AshWorkloadPlugin);
    }
}
