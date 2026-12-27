//! BLAS 地址表写入：每槽的锚档资产地址，光线求交实例引用它。
//!
//! 两条写入路径：模型脏行的增量写（[`write_blas_address_rows`]）与 BLAS/LOD 集合变化时的
//! 当前帧槽整表重写（[`write_blas_addresses_slot`]）。只写 fence 确认空闲的本帧槽，绝不碰
//! 在飞帧槽，避免跨帧写读竞态。锚档解析见 [`blas_asset_id`]。
//!
//! 同 [`super::instance_rings`]：driver 层写入用例，`InstanceTable` 只作落点，写成自由
//! 函数以保持 `driver → render` 的依赖方向。

use bevy::asset::AssetId;
use bevy::prelude::*;

use crate::common::error_syntax::ResultTierExt;
use crate::render::{instance_abi::BLAS_ADDRESS_SIZE, InstanceTable, MeshPool, RayScene};
use crate::scene::{InstanceLedger, InstanceRow, LodGroups};

use super::row_with_slot;

/// 解析 LOD 组的光追 BLAS 资产身份（与 `objects[slot]` 同源），委托 [`LodGroups::blas_asset_id`]。
pub(crate) fn blas_asset_id(
    pool: &MeshPool,
    lod_groups: &LodGroups,
    mesh_id: AssetId<Mesh>,
    floor_anchor: bool,
) -> AssetId<Mesh> {
    lod_groups.blas_asset_id(pool, mesh_id, floor_anchor)
}

/// 解析账本行在 `objects[slot]` 上实际绑定的网格身份，确保 TLAS BLAS 与几何索引/顶点区 100% 同源。
fn row_blas_asset_id(
    pool: &MeshPool,
    lod_groups: &LodGroups,
    row: &InstanceRow,
    floor_anchor: bool,
) -> AssetId<Mesh> {
    if let Some((bound_mesh_id, _, _)) = row.bound {
        return bound_mesh_id;
    }
    blas_asset_id(pool, lod_groups, row.mesh.id(), floor_anchor)
}

/// 写本帧槽 BLAS 地址表（增量）：行的锚档资产地址；未建成/未驻留写 0（实例引用 0 合法）。
/// 光线求交关（或行不在 dirty 集）零写入。
#[allow(clippy::too_many_arguments)]
pub(crate) fn write_blas_address_rows(
    table: &mut InstanceTable,
    ledger: &InstanceLedger,
    pool: &MeshPool,
    lod_groups: &LodGroups,
    ray: &RayScene,
    entities: &[Entity],
    slot_frame: usize,
    floor_anchor: bool,
) -> Result<(), BevyError> {
    if entities.is_empty() {
        return Ok(());
    }
    // 先取 (槽号, 实际绑定网格) 序列，避免与 ring 的可变借用同域
    let rows: Vec<(u32, AssetId<Mesh>)> = entities
        .iter()
        .filter_map(|e| {
            let (row, slot) = row_with_slot(ledger, *e)?;
            Some((slot, row_blas_asset_id(pool, lod_groups, row, floor_anchor)))
        })
        .collect();
    let Some(ring) = table.blas_address_ring(slot_frame) else {
        return Ok(());
    };
    for (slot, id) in rows {
        let address = ray.blas_address(id).unwrap_or(0);
        ring.write(u64::from(slot) * BLAS_ADDRESS_SIZE, &address.to_le_bytes())
            .or_fatal("BLAS 地址表写失败，渲染链无法继续")?;
    }
    Ok(())
}

/// 整表重写当前帧槽的 BLAS 地址表（BLAS/LOD 集合变化时）：只写 fence 已确认空闲的
/// `frame` 槽位，不触碰另一在飞帧槽；另一槽在下一帧 fence 就绪后按各自代际自行补写。
/// 光线求交关时零写入。
pub(crate) fn write_blas_addresses_slot(
    table: &mut InstanceTable,
    ledger: &InstanceLedger,
    pool: &MeshPool,
    lod_groups: &LodGroups,
    ray: &RayScene,
    frame: usize,
    floor_anchor: bool,
) -> Result<(), BevyError> {
    let Some(ring) = table.blas_address_ring(frame) else {
        return Ok(());
    };
    for (_, row) in ledger.rows() {
        let Some(slot) = row.instance_slot else {
            continue;
        };
        let id = row_blas_asset_id(pool, lod_groups, row, floor_anchor);
        let address = ray.blas_address(id).unwrap_or(0);
        ring.write(u64::from(slot) * BLAS_ADDRESS_SIZE, &address.to_le_bytes())
            .or_fatal("BLAS 地址表整表重写失败，渲染链无法继续")?;
    }
    Ok(())
}
