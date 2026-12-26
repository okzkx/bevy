//! 贴图渐进式 Mipmap 升降级调度与 BCn 上传条目组装：
//! 扫描已驻留可流送贴图，优先释放超预算显存（远→近降级回低清尾部），再按距相机近→远无缝升级至高清 Mip 0。

use std::collections::HashMap;

use bevy::{asset::AssetId, image::Image, prelude::*};

use crate::common::material::AshMaterial;

use crate::driver::assets::{tail_base_mip, BakedBcn, BcnWorkOutcome, BcnWorkerPool, TextureRole};
use crate::render::{ImageMipInfo, ImageSpec};
use crate::scene::{material_texture_handles, InstanceLedger, UploadBudgetSettings};

use super::prepare::{FrameBudgetTracker, MipTransitionKind, ReadyAssets, ReadyImage};
use super::{BcnImageMeta, UploadData, UploadState};

/// 后台 BCn 队列在途任务软上限（保持低延迟响应新近处请求与降级请求）。
pub(super) const MAX_BCN_IN_FLIGHT: usize = 48;
/// 每帧最多新提交多少个磁盘缓存 Mip 升降级读取任务。
const MAX_MIP_RANGE_SUBMITS_PER_FRAME: usize = 16;

/// 把后台产出的 [`BakedBcn`] 包装为待上传 [`ReadyImage`] 并记入预算与追踪元数据。
#[allow(clippy::too_many_arguments)]
pub(super) fn build_bcn_ready_image(
    id: AssetId<Image>,
    mut spec: ImageSpec,
    replace: bool,
    cache_key: u64,
    role: TextureRole,
    baked: BakedBcn,
    image_epoch: u64,
    tail_max_dim: u32,
    transition: Option<MipTransitionKind>,
    tracker: &mut FrameBudgetTracker,
) -> ReadyImage {
    tracker.note_image(baked.total_bytes());
    let (mip_info, meta) = build_bcn_tracking(
        cache_key,
        role,
        &spec.sampler,
        &baked,
        image_epoch,
        tail_max_dim,
    );
    apply_baked_spec(&mut spec, &baked);
    ReadyImage {
        id,
        spec,
        replace,
        bcn: baked,
        mip_info,
        bcn_meta: meta,
        transition,
    }
}

/// 扫描已驻留的可流送贴图，驱动「低清尾部 → 高清 Mip 0」无缝升级与「超预算 → 低清尾部」降级。
pub(super) fn schedule_mip_transitions(
    data: &mut UploadData,
    state: &mut UploadState,
    settings: &UploadBudgetSettings,
    cam_pos: Option<Vec3>,
    tracker: &mut FrameBudgetTracker,
    ready: &mut ReadyAssets,
) {
    if state.bcn_meta.is_empty() {
        return;
    }
    // 先筛选确实需要换挡的贴图；稳态帧列表为空，零距离遍历开销
    let mut pending: Vec<(AssetId<Image>, u32, u32)> = Vec::new();
    for (&id, meta) in &state.bcn_meta {
        if data.invalidations.image_pending(id) {
            continue; // 内容正要重传，由 fresh_images 路径接管
        }
        let Some(info) = data.image_cache.mip_info(id) else {
            continue;
        };
        if !info.streamable() {
            continue;
        }
        let desired = if !settings.mip_streaming_enabled {
            0
        } else {
            data.mip_demand
                .pinned_base_mip(id)
                .map_or(0, |pinned| pinned.min(meta.tail_base_mip))
        };
        if desired != info.resident_base_mip {
            pending.push((id, info.resident_base_mip, desired));
        }
    }
    if pending.is_empty() {
        return;
    }

    let dist_map = cam_pos
        .map(|cam| collect_resident_image_distances(&data.ledger, &data.std_materials, cam))
        .unwrap_or_default();

    // 排序：降级（释放显存）绝对优先，其次升级按离相机由近到远
    pending.sort_by(|a, b| {
        let a_down = a.2 > a.1;
        let b_down = b.2 > b.1;
        b_down.cmp(&a_down).then_with(|| {
            let da = dist_map.get(&a.0).copied().unwrap_or(f32::INFINITY);
            let db = dist_map.get(&b.0).copied().unwrap_or(f32::INFINITY);
            if a_down {
                db.total_cmp(&da) // 降级：远处优先
            } else {
                da.total_cmp(&db) // 升级：近处优先
            }
        })
    });

    let mut range_submits = 0usize;
    for (id, current_mip, desired_mip) in pending {
        let Some(meta) = state.bcn_meta.get(&id).cloned() else {
            continue;
        };
        let is_downgrade = desired_mip > current_mip;
        let transition = if is_downgrade {
            MipTransitionKind::Downgrade
        } else {
            MipTransitionKind::Upgrade
        };

        // 检查后台池是否已把目标 Mip 区间读好；若条目已过期、目标级不符或报错则立即移除释放内存。
        let matching_ready = if let Some(entry) = state.ready_bcn.get(&id) {
            let matches = entry.image_epoch == meta.image_epoch
                && match &entry.outcome {
                    Ok(BcnWorkOutcome::CacheHit(b) | BcnWorkOutcome::Baked(b)) => {
                        b.base_mip == desired_mip
                    }
                    Ok(BcnWorkOutcome::CacheMiss) => true,
                    Err(_) => false,
                };
            if !matches {
                state.ready_bcn.remove(&id);
            }
            matches
        } else {
            false
        };

        if matching_ready {
            // 降级只占几 KB 却能立刻省下几 MB 显存，不受单帧字节上限拦截，但受张数上限控制
            let allowed = if is_downgrade {
                tracker.can_take_downgrade()
            } else {
                tracker.can_take_image()
            };
            if !allowed {
                ready.deferred = true;
                continue;
            }
            if let Some(entry) = state.ready_bcn.remove(&id) {
                match entry.outcome {
                    Ok(BcnWorkOutcome::CacheHit(baked) | BcnWorkOutcome::Baked(baked)) => {
                        let spec = ImageSpec {
                            width: baked.width,
                            height: baked.height,
                            format: baked.format,
                            mip_levels: baked.mip_levels,
                            sampler: meta.sampler.clone(),
                        };
                        ready.image_specs.push(build_bcn_ready_image(
                            id,
                            spec,
                            true,
                            entry.cache_key,
                            entry.role,
                            baked,
                            meta.image_epoch,
                            settings.tail_max_dim,
                            Some(transition),
                            tracker,
                        ));
                        continue;
                    }
                    Ok(BcnWorkOutcome::CacheMiss) => {
                        // 磁盘缓存被外部删掉时回退从源像素重烤
                        if let Some(image) = data.image_assets.get(id)
                            && let Some(pixels) = image.data.as_ref()
                        {
                            let workers = state
                                .bcn_workers
                                .get_or_insert_with(BcnWorkerPool::open_default);
                            workers.submit_rgba(
                                id,
                                meta.image_epoch,
                                if is_downgrade { 2 } else { 1500 },
                                meta.role,
                                image.width(),
                                image.height(),
                                pixels,
                                Some(desired_mip),
                                settings.tail_max_dim,
                            );
                        }
                        continue;
                    }
                    Err(_) => continue,
                }
            }
        }

        // 提交快速磁盘偏移读取任务（不克隆源像素，纯按偏移 seek 读目标 Mip 区间）
        let workers = state
            .bcn_workers
            .get_or_insert_with(BcnWorkerPool::open_default);
        if range_submits < MAX_MIP_RANGE_SUBMITS_PER_FRAME
            && workers.in_flight_count() < MAX_BCN_IN_FLIGHT
        {
            let dist = dist_map.get(&id).copied().unwrap_or(500.0);
            let priority = if is_downgrade {
                1
            } else {
                1000 + (dist.clamp(0.0, 2000.0) as u32)
            };
            if workers.submit_cache_range(
                id,
                meta.image_epoch,
                priority,
                meta.role,
                meta.cache_key,
                desired_mip,
            ) {
                range_submits += 1;
            }
        }
    }
}

/// 统计当前在场引用中每张贴图离相机的最近距离（仅在有待换挡贴图时调用）。
fn collect_resident_image_distances(
    ledger: &InstanceLedger,
    std_materials: &Assets<AshMaterial>,
    cam_pos: Vec3,
) -> HashMap<AssetId<Image>, f32> {
    let mut mat_dist: HashMap<AssetId<AshMaterial>, f32> = HashMap::new();
    for (_entity, row) in ledger.rows() {
        let dist = (row.model.w_axis.truncate() - cam_pos).length();
        mat_dist
            .entry(row.material.id())
            .and_modify(|d| *d = d.min(dist))
            .or_insert(dist);
    }
    let mut img_dist: HashMap<AssetId<Image>, f32> = HashMap::new();
    for (mat_id, dist) in mat_dist {
        let Some(mat) = std_materials.get(mat_id) else {
            continue;
        };
        for img_id in material_texture_handles(mat)
            .into_iter()
            .flatten()
            .map(Handle::id)
        {
            img_dist
                .entry(img_id)
                .and_modify(|d| *d = d.min(dist))
                .or_insert(dist);
        }
    }
    img_dist
}

fn build_bcn_tracking(
    cache_key: u64,
    role: TextureRole,
    sampler: &bevy::image::ImageSamplerDescriptor,
    baked: &BakedBcn,
    image_epoch: u64,
    tail_max_dim: u32,
) -> (ImageMipInfo, BcnImageMeta) {
    let tail_mip = tail_base_mip(
        baked.full_width,
        baked.full_height,
        baked.full_mip_levels,
        tail_max_dim,
    );
    let mip_info = ImageMipInfo {
        resident_base_mip: baked.base_mip,
        full_width: baked.full_width,
        full_height: baked.full_height,
        full_mip_levels: baked.full_mip_levels,
        tail_base_mip: tail_mip,
    };
    let meta = BcnImageMeta {
        cache_key,
        role,
        sampler: sampler.clone(),
        tail_base_mip: tail_mip,
        image_epoch,
    };
    (mip_info, meta)
}

fn apply_baked_spec(spec: &mut ImageSpec, baked: &BakedBcn) {
    spec.format = baked.format;
    spec.width = baked.width;
    spec.height = baked.height;
    spec.mip_levels = baked.mip_levels;
}
