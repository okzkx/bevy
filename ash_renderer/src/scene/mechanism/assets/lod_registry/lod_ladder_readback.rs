use bevy::prelude::*;

/// LOD 阶梯读回：实体号与各档资产身份（对账锚点，BRP `spawn_lod` 返回值）。
#[derive(Debug)]
pub struct LodLadderReadback {
    pub entity: Entity,
    /// 各档 mesh 资产身份（level 0 = 基准，与实体 Mesh3d 同身份）。
    pub levels: Vec<AssetId<Mesh>>,
}
