use std::collections::HashSet;

use bevy::{asset::AssetId, ecs::error::BevyError, prelude::*};

use crate::common::error_syntax::ResultTierExt;

use super::{UploadData, UploadState};

/// 统一排空点(内容重传/卸载/替换换下的旧资源):"图形最后使用 = 全部帧槽 fence"且
/// "上传完成 = 停尸房票据"后才销毁/归还,各路径空房判定,非空才等待。排空失败不重试,
/// 致命退出。
///
/// 对象表排空先于本帧槽位分配:复用槽的旧记录读者已全部收口,新记录写入无竞态。
/// 返回归还的描述符槽数。
pub(super) fn drain_graveyards(data: &mut UploadData) -> Result<(usize, Vec<u32>), BevyError> {
    let UploadData {
        ledger,
        instance_table,
        frames,
        pool,
        image_cache,
        tables,
        uploader,
        ray,
        ..
    } = data;
    let mut wait_draws = || frames.wait_all_inflight();
    image_cache
        .drain_graveyard(uploader, &mut wait_draws)
        .or_fatal("贴图待回收队列排空失败(帧侧等待),上传链无法继续")?;
    pool.drain_graveyard(uploader, &mut wait_draws)
        .or_fatal("网格区间待回收队列排空失败(帧侧等待),上传链无法继续")?;
    let drained_slots = tables
        .drain_retired_slots(&mut wait_draws)
        .or_fatal("描述符槽回收排空失败(帧侧等待),上传链无法继续")?;
    // 行删除/换绑换下的旧实例槽(update_ledger 交接而来)进对象表停尸房
    for slot in ledger.take_freed_slots() {
        instance_table.retire_object_slot(slot);
    }
    let cleared_object_slots = instance_table
        .drain_graveyard(&mut wait_draws)
        .or_fatal("对象表待回收队列排空失败(帧侧等待),上传链无法继续")?;
    // BLAS 停尸房同一等待点：旧 AS/scratch 在飞帧用完才拆
    if let Some(ray) = ray.as_mut() {
        ray.ray_mut().drain(&mut wait_draws)
            .or_fatal("BLAS 停尸房排空失败(帧侧等待),上传链无法继续")?;
    }
    Ok((drained_slots, cleared_object_slots))
}

/// 卸载回收:待回收身份的驻留条目进停尸房(下帧排空),描述符槽进待回收账,失效凭据
/// 一并清除(资产已不在容器)。
///
/// 坑:必须先于脏行盘点——同帧"卸载又重载同身份"的行要看到驻留已出账,否则被旧条目
/// 误判为已完成。
pub(super) fn reclaim_retired(
    data: &mut UploadData,
    drained_slots: usize,
    state: &mut UploadState,
) -> bool {
    let UploadData {
        ledger,
        invalidations,
        retirements,
        lod_groups,
        pool,
        image_cache,
        tables,
        ray,
        ..
    } = data;
    let mut mesh_reclaimed = 0u64;
    let mut image_reclaimed = 0u64;
    let mut affected_meshes: HashSet<AssetId<Mesh>> = HashSet::new();
    for id in retirements.take_meshes() {
        if pool.retire(id).is_some() {
            mesh_reclaimed += 1;
        }
        // BLAS 跟着资产退场：进停尸房（下轮 drain 等帧侧用完再拆），地址表按槽重扫
        if let Some(ray) = ray.as_mut() {
            ray.ray_mut().retire_blas(id);
        }
        invalidations.consume_mesh(id);
        // 驻留出账后,以该身份为锚的行可能翻暂缓(基准锚直引 + 保底档锚经组反查)，收拢后单趟 O(N) 标脏
        affected_meshes.insert(id);
        if let Some(base) = lod_groups.base_of(id) {
            affected_meshes.insert(base);
        }
    }
    if !affected_meshes.is_empty() {
        let affected_entities: Vec<Entity> = ledger
            .rows()
            .filter(|(_, row)| affected_meshes.contains(&row.mesh.id()))
            .map(|(entity, _)| entity)
            .collect();
        for entity in affected_entities {
            ledger.mark_assembly_stale(entity);
        }
    }
    for id in retirements.take_images() {
        if image_cache.retire(id, tables) {
            image_reclaimed += 1;
        }
        if let Some(workers) = state.bcn_workers.as_mut() {
            workers.cancel(id);
        }
        state.ready_bcn.remove(&id);
        state.bcn_meta.remove(&id);
        invalidations.consume_image(id);
    }
    let reclaimed = mesh_reclaimed + image_reclaimed;
    retirements.stats.resident_reclaimed_total += reclaimed;
    retirements.stats.slots_reclaimed_total += drained_slots as u64;
    if reclaimed > 0 || drained_slots > 0 {
        debug!(
            "卸载回收完成:驻留条目 {reclaimed} 个(mesh {mesh_reclaimed} + image {image_reclaimed},区间/旧图进待回收队列下帧排空),\
             描述符槽归还 {drained_slots} 条"
        );
    }
    mesh_reclaimed > 0
}
