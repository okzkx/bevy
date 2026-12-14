use std::collections::HashSet;

use bevy::{asset::AssetId, ecs::error::BevyError, prelude::*};

use crate::{common::error_syntax::ResultTierExt, driver::drawlist::blas_asset_id};

use super::UploadData;

/// BLAS 排建重扫：账本行的锚档资产（LOD 组按"最粗已驻留变体"）各排一份，幂等——
/// 已建成/已排队的直接跳过。驻留出账后新锚变体到货的组也在这里换档。
pub(super) fn reconcile_blas_builds(data: &mut UploadData) -> Result<(), BevyError> {
    let UploadData {
        ray,
        pool,
        ledger,
        lod_groups,
        ctx,
        ..
    } = data;
    let Some(ray) = ray.as_mut().map(|g| g.ray_mut()) else {
        return Ok(());
    };
    let (Some(vertex), Some(index)) = (pool.vertex_buffer(), pool.index_buffer()) else {
        return Ok(());
    };
    let mut wanted: HashSet<AssetId<Mesh>> = HashSet::new();
    for (_, row) in ledger.rows() {
        wanted.insert(blas_asset_id(pool, lod_groups, row.mesh.id()));
    }
    let mut built = 0usize;
    for id in wanted {
        let Some(slot) = pool.resident(id) else {
            continue; // 锚档未驻留：该组暂不建 BLAS（地址 0，到货后下一轮再排）
        };
        let slot = *slot;
        if ray
            .ensure_blas(ctx, id, &slot, vertex, index)
            .or_fatal("BLAS 排建失败，渲染链无法继续")?
        {
            built += 1;
        }
    }
    if built > 0 {
        debug!("BLAS 排建: 本轮新增 {built} 份(构建命令在本帧 ② 段录制)");
    }
    Ok(())
}
