use bevy::prelude::*;

/// 加载中句柄的资产 ID；加载完成前后保持不变。
#[derive(Debug)]
pub struct LoadedMeshReadback {
    pub entity: Entity,
    pub mesh: AssetId<Mesh>,
}
