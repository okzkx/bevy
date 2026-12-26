//! 组装 DrawList 并写本帧的数据环：把账本（[`crate::scene::InstanceLedger`]）的每一行，
//! 汇成"可绘行的实例槽号列表"，再把模型环/材质环/在场环/LOD 变体表环写到本帧槽。
//!
//! GPU 侧怎么画：槽号列表写进在场环，build_indirect 只为列表里的行组装一条间接绘制
//! 命令。列表直接取自账本，不是回读 GPU 的可见结果。每行的 GPU 内容分两处——对象表
//! 每槽只写一次，模型环每帧增量写、材质环每帧全量写。环写入只在 `draw_frame` 的
//! `wait_for_slot` 之后进行（等 fence 的同步依据与同帧 UBO 相同），细节见
//! `render::resident::tables::instance_table` 的模块文档。
//!
//! 一行能不能画，按三项判定：缺实例槽、锚点 mesh 还没驻留、材质容器缺席，命中任一项
//! 就把该行暂缓，资源就绪后自动恢复；缺贴图不算暂缓，用白图兜底照画。暂缓行不进在场
//! 环，自然没有绘制命令，GPU 侧无需特判。
//!
//! 增量组装：遍历由账本的组装缓存维护，本模块只提供可绘判定闭包
//! （[`DrawabilitySources::eval`]）并触发 `assembly_update`。账本行集没变的帧零遍历、
//! 零重建；全量遍历 `assemble_reference` 只在 BRP 对照模式下逐帧核对用。
//!
//! 按职责分文件：
//! - [`drawability_sources`]：可绘判定的输入与闭包
//! - [`assemble`]：增量组装与对照校验
//! - [`instance_rings`]：模型/材质/在场/LOD 表四环写入
//! - [`blas_addresses`]：锚档解析与 BLAS 地址表写入
//! - [`parity_dirty`]：本帧槽的奇偶脏集
//!
//! 环写入是 driver 层的用例，写成接收 `&mut InstanceTable` 的自由函数而非该类型的固有
//! 方法：`InstanceTable` 的类型与其方法表留在 `render` 层，依赖方向保持 `driver → render`。

use bevy::{asset::AssetId, prelude::*};

use crate::render::{MeshPool, MeshSlot, MAX_LOD_LEVELS};
use crate::scene::{InstanceLedger, InstanceRow, LodGroups};

mod assemble;
mod blas_addresses;
mod drawability_sources;
mod instance_rings;
mod parity_dirty;

pub(crate) use self::assemble::{assemble_update, verify_assembly};
pub(crate) use self::blas_addresses::{
    blas_asset_id, write_blas_address_rows, write_blas_addresses_slot,
};
pub(crate) use self::drawability_sources::DrawabilitySources;
pub(crate) use self::instance_rings::{
    write_lod_table_ring, write_material_ring, write_model_ring, write_presence_ring,
};
pub(crate) use self::parity_dirty::ParityDirty;

/// 返回账本行及其已分配的实例槽；行已移除或槽尚未分配时返回 `None`。
pub(super) fn row_with_slot(ledger: &InstanceLedger, entity: Entity) -> Option<(&InstanceRow, u32)> {
    let row = ledger.row(entity)?;
    Some((row, row.instance_slot?))
}

/// 优先查询基准网格（LOD 0）的驻留槽；开启保底锚淘汰基准档时，按由细到粗顺序回退到已驻留变体槽。
pub(in crate::driver) fn resident_mesh_slot<'a>(
    pool: &'a MeshPool,
    lod_groups: &LodGroups,
    mesh_id: AssetId<Mesh>,
) -> Option<&'a MeshSlot> {
    if let Some(slot) = pool.resident(mesh_id) {
        return Some(slot);
    }
    let levels = lod_groups.levels_of(mesh_id)?;
    for handle in levels.iter().skip(1).take((MAX_LOD_LEVELS as usize).saturating_sub(1)) {
        if let Some(handle) = handle
            && let Some(slot) = pool.resident(handle.id())
        {
            return Some(slot);
        }
    }
    None
}
