//! 资产流送与账本插件组：稳定槽实例账本、资产变更事件、异步就绪追踪与显存驻留预算规划。

use bevy::prelude::*;

use crate::scene::mechanism::{
    AshAssetEventPlugin, AshLedgerPlugin, AshReadinessPlugin, AshResidencyPlugin,
};

/// 实例账本、资产事件、异步就绪与显存驻留流送组合插件。
pub struct SceneAssetStreamingPlugin;

impl Plugin for SceneAssetStreamingPlugin {
    fn build(&self, app: &mut App) {
        app
            // 稳定槽实例账本：PostUpdate 传播后增量维护可渲染实体与脏集
            .add_plugins(AshLedgerPlugin)
            // 监听网格/材质/贴图的修改、卸载与加载失败事件并联动脏集与回收账
            .add_plugins(AshAssetEventPlugin)
            // 异步加载就绪身份账：显式追踪等待、失败出队与中途取消
            .add_plugins(AshReadinessPlugin)
            // 显存驻留预算与 LOD/Mip 需求规划（Last 中排在上传编排之前，默认全常驻）
            .add_plugins(AshResidencyPlugin);
    }
}
