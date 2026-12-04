use bevy::asset::AssetId;
use bevy::pbr::StandardMaterial;
use bevy::prelude::*;

use crate::render::{material_is_transparent, MeshPool, MAX_LOD_LEVELS};
use crate::scene::{anchor_level, InstanceRow, LodGroups};

/// 可绘判定的输入来源：增量组装、全量参照与环写入共用的一束引用。
#[derive(Clone, Copy)]
pub(crate) struct DrawabilitySources<'a> {
    pub(crate) pool: &'a MeshPool,
    pub(crate) std_materials: &'a Assets<StandardMaterial>,
    pub(crate) lod_groups: &'a LodGroups,
    /// 保底锚开关：开启时 LOD 组行的锚 = 组内最粗变体（level MAX-1），该档缺席退回基准。
    pub(crate) floor_anchor: bool,
}

impl<'a> DrawabilitySources<'a> {
    /// 可绘锚解析来源（组装、对照与环写共用；传字段引用——收整个 scene 会钉死
    /// 后续对 ledger 的可变借用）。
    pub(crate) fn new(
        pool: &'a MeshPool,
        std_materials: &'a Assets<StandardMaterial>,
        lod_groups: &'a LodGroups,
        floor_anchor: bool,
    ) -> Self {
        Self {
            pool,
            std_materials,
            lod_groups,
            floor_anchor,
        }
    }

    /// 可绘判定闭包：实例槽缺 / 锚未驻留 / 材质容器缺席 = None（暂缓）；
    /// 可绘 = (槽号, 材质身份, 是否进透明层)。
    pub(crate) fn eval(
        self,
    ) -> impl FnMut(&InstanceRow) -> Option<(u32, AssetId<StandardMaterial>, bool)> + 'a {
        move |row| {
            let slot = row.instance_slot?;
            let mesh_id = row.mesh.id();
            let anchor_id = match self.lod_groups.levels_of(mesh_id) {
                Some(levels) => {
                    let level = anchor_level(
                        self.floor_anchor,
                        levels[(MAX_LOD_LEVELS - 1) as usize].is_some(),
                    );
                    levels[level as usize].as_ref().map_or(mesh_id, Handle::id)
                }
                None => mesh_id,
            };
            self.pool.resident(anchor_id)?;
            let material = self.std_materials.get(&row.material)?;
            let transparent = material_is_transparent(material);
            Some((slot, row.material.id(), transparent))
        }
    }
}
