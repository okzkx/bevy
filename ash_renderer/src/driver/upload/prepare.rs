use std::collections::{HashMap, HashSet};
use std::time::Instant;

use bevy::{asset::AssetId, image::Image, pbr::StandardMaterial, prelude::*};

use crate::driver::assets::{tail_base_mip, BakedBcn, BcnWorkOutcome, BcnWorkerPool};
use crate::render::{convert_mesh, image_spec, ConvertedMesh, ImageMipInfo, ImageSpec};
use crate::scene::{material_texture_handles, UploadBudgetSettings};

use super::row_scan::RowScan;
use super::{BcnImageMeta, BcnReadyEntry, UploadData, UploadState};

/// 贴图上传时的 Mip 换挡方向（供统计计数）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MipTransitionKind {
    Upgrade,
    Downgrade,
}

/// 待上传的单个贴图条目：包含像素/压缩产物、流送元信息与换挡标记。
pub(super) struct ReadyImage {
    pub(super) id: AssetId<Image>,
    pub(super) handle: Handle<Image>,
    pub(super) spec: ImageSpec,
    pub(super) replace: bool,
    pub(super) bcn: Option<BakedBcn>,
    pub(super) mip_info: ImageMipInfo,
    pub(super) bcn_meta: Option<BcnImageMeta>,
    pub(super) transition: Option<MipTransitionKind>,
}

/// 转换/规格映射与分帧预算裁剪后的本帧上传清单。
#[derive(Default)]
pub(super) struct ReadyAssets {
    /// (身份, 转换结果, 是否换条目重传)
    pub(super) converted: Vec<(AssetId<Mesh>, ConvertedMesh, bool)>,
    pub(super) image_specs: Vec<ReadyImage>,
    pub(super) pending_meshes: usize,
    pub(super) pending_images: usize,
    pub(super) marked_meshes: HashSet<AssetId<Mesh>>,
    pub(super) marked_images: HashSet<AssetId<Image>>,
    /// 本帧是否因触发上传预算而把部分已就绪资产顺延到下一帧。
    pub(super) deferred: bool,
    /// 本帧准备阶段消耗的 CPU 毫秒数。
    pub(super) prep_ms: f32,
}

/// 每帧最多新提交多少个源像素 BCn 烘焙任务（防单帧克隆大量 16MB 像素缓冲造成内存尖峰）。
const MAX_NEW_RGBA_SUBMITS_PER_FRAME: usize = 24;
/// 后台 BCn 队列在途任务软上限（保持低延迟响应新近处请求与降级请求）。
const MAX_BCN_IN_FLIGHT: usize = 48;
/// 每帧最多新提交多少个磁盘缓存 Mip 升降级读取任务。
const MAX_MIP_RANGE_SUBMITS_PER_FRAME: usize = 16;

/// 分帧预算状态追踪器（保证每帧至少放行 1 项避免单个超大资产饿死）。
struct FrameBudgetTracker {
    started: Instant,
    settings: UploadBudgetSettings,
    bytes: u64,
    meshes: usize,
    images: usize,
}

impl FrameBudgetTracker {
    fn new(settings: UploadBudgetSettings) -> Self {
        Self {
            started: Instant::now(),
            settings,
            bytes: 0,
            meshes: 0,
            images: 0,
        }
    }

    fn total_taken(&self) -> usize {
        self.meshes + self.images
    }

    fn elapsed_ms(&self) -> f32 {
        self.started.elapsed().as_secs_f32() * 1000.0
    }

    /// 通用时间/字节预算是否已触线（至少放行 1 项以防超大单资产永久饿死）。
    fn time_or_bytes_exhausted(&self) -> bool {
        if !self.settings.enabled || self.total_taken() == 0 {
            return false;
        }
        let time_hit = self.settings.max_frame_ms > 0.0
            && self.elapsed_ms() >= self.settings.max_frame_ms;
        let bytes_hit = self.settings.max_bytes_per_frame > 0
            && self.bytes >= self.settings.max_bytes_per_frame;
        time_hit || bytes_hit
    }

    fn can_take_mesh(&self) -> bool {
        if !self.settings.enabled || self.total_taken() == 0 {
            return true;
        }
        if self.settings.max_meshes_per_frame > 0
            && self.meshes >= self.settings.max_meshes_per_frame
        {
            return false;
        }
        !self.time_or_bytes_exhausted()
    }

    fn can_take_image(&self) -> bool {
        if !self.settings.enabled || self.total_taken() == 0 {
            return true;
        }
        if self.settings.max_images_per_frame > 0
            && self.images >= self.settings.max_images_per_frame
        {
            return false;
        }
        !self.time_or_bytes_exhausted()
    }

    fn note_mesh(&mut self, bytes: u64) {
        self.meshes += 1;
        self.bytes = self.bytes.saturating_add(bytes);
    }

    fn note_image(&mut self, bytes: u64) {
        self.images += 1;
        self.bytes = self.bytes.saturating_add(bytes);
    }
}

/// 转换/规格映射 + 分帧预算裁剪 + 贴图 Mipmap 渐进升降级调度。
pub(super) fn prepare_assets(
    data: &mut UploadData,
    scan: &mut RowScan,
    state: &mut UploadState,
    cam_pos: Option<Vec3>,
) -> ReadyAssets {
    // 非阻塞收割后台 BCn 工作池已完成的产物
    if let Some(workers) = state.bcn_workers.as_mut() {
        for res in workers.drain_ready() {
            state.ready_bcn.insert(
                res.id,
                BcnReadyEntry {
                    image_epoch: res.image_epoch,
                    cache_key: res.cache_key,
                    role: res.role,
                    outcome: res.outcome,
                },
            );
        }
    }

    let settings = *data.budget_settings;
    let mut tracker = FrameBudgetTracker::new(settings);
    let mut ready = ReadyAssets::default();

    // —— 1. 网格腿（已按距相机由近到远排序）——
    for (id, handle, replace) in scan.fresh_meshes.drain(..) {
        if !tracker.can_take_mesh() {
            ready.deferred = true;
            if data.readiness.is_pending_mesh(id) {
                ready.marked_meshes.insert(id);
            }
            continue;
        }
        match data.meshes.get(&handle) {
            None => {
                ready.pending_meshes += 1;
                data.readiness.mark_pending_mesh(id);
                ready.marked_meshes.insert(id);
            }
            Some(mesh) => match convert_mesh(mesh) {
                Ok(c) => {
                    let bytes = (c.vertices.len() + c.indices.len()) as u64;
                    tracker.note_mesh(bytes);
                    ready.converted.push((id, c, replace));
                }
                Err(e) => {
                    if state.warned.insert(id) {
                        warn!("mesh {id:?} 转换拒绝({e}),本步不绘制该资产,帧循环照常");
                    }
                    data.readiness.expel_mesh(id);
                }
            },
        }
    }

    // —— 2. 新贴图腿（优先低清尾部保底，后台异步烘焙不阻塞主线程）——
    let mut bcn_submits = 0usize;
    let fresh_images = std::mem::take(&mut scan.fresh_images);
    for (id, handle, replace) in fresh_images {
        let Some(image) = data.image_assets.get(&handle) else {
            ready.pending_images += 1;
            data.readiness.mark_pending_image(id);
            ready.marked_images.insert(id);
            continue;
        };
        let mut spec = match image_spec(image) {
            Ok(spec) => spec,
            Err(e) => {
                if state.warned_images.insert(id) {
                    warn!("贴图 {id:?} 规格拒绝({e}),本步不采样该资产,帧循环照常");
                }
                data.readiness.expel_image(id);
                continue;
            }
        };
        let Some(&role) = scan.image_roles.get(&id) else {
            if !tracker.can_take_image() {
                ready.deferred = true;
                if data.readiness.is_pending_image(id) {
                    ready.marked_images.insert(id);
                }
                continue;
            }
            state.bcn_passthrough += 1;
            let bytes = u64::from(spec.width) * u64::from(spec.height) * 4;
            tracker.note_image(bytes);
            let mip_info = ImageMipInfo {
                resident_base_mip: 0,
                full_width: spec.width,
                full_height: spec.height,
                full_mip_levels: spec.mip_levels,
                tail_base_mip: 0,
            };
            ready.image_specs.push(ReadyImage {
                id,
                handle,
                spec,
                replace,
                bcn: None,
                mip_info,
                bcn_meta: None,
                transition: None,
            });
            continue;
        };
        let Some(pixels) = image.data.as_ref() else {
            if !tracker.can_take_image() {
                ready.deferred = true;
                continue;
            }
            state.bcn_passthrough += 1;
            let mip_info = ImageMipInfo {
                resident_base_mip: 0,
                full_width: spec.width,
                full_height: spec.height,
                full_mip_levels: spec.mip_levels,
                tail_base_mip: 0,
            };
            ready.image_specs.push(ReadyImage {
                id,
                handle,
                spec,
                replace,
                bcn: None,
                mip_info,
                bcn_meta: None,
                transition: None,
            });
            continue;
        };

        let epoch = data.invalidations.image_epoch(id);
        let ready_matches = state
            .ready_bcn
            .get(&id)
            .is_some_and(|entry| entry.image_epoch == epoch);
        if ready_matches {
            if !tracker.can_take_image() {
                ready.deferred = true;
                if data.readiness.is_pending_image(id) {
                    ready.marked_images.insert(id);
                }
                continue;
            }
            if let Some(entry) = state.ready_bcn.remove(&id) {
                match entry.outcome {
                    Err(e) => {
                        if state.warned_images.insert(id) {
                            warn!("贴图 {id:?} BCn 烘焙拒绝({e}),本步不采样该资产,帧循环照常");
                        }
                        data.readiness.expel_image(id);
                        continue;
                    }
                    Ok(BcnWorkOutcome::CacheHit(baked)) => {
                        state.bcn_cache_hits += 1;
                        let bytes = baked.total_bytes();
                        tracker.note_image(bytes);
                        let (mip_info, meta) = build_bcn_tracking(
                            &handle,
                            entry.cache_key,
                            entry.role,
                            &spec.sampler,
                            &baked,
                            epoch,
                            settings.tail_max_dim,
                        );
                        apply_baked_spec(&mut spec, &baked);
                        ready.image_specs.push(ReadyImage {
                            id,
                            handle,
                            spec,
                            replace,
                            bcn: Some(baked),
                            mip_info,
                            bcn_meta: Some(meta),
                            transition: None,
                        });
                        continue;
                    }
                    Ok(BcnWorkOutcome::Baked(baked)) => {
                        state.bcn_baked += 1;
                        let bytes = baked.total_bytes();
                        tracker.note_image(bytes);
                        let (mip_info, meta) = build_bcn_tracking(
                            &handle,
                            entry.cache_key,
                            entry.role,
                            &spec.sampler,
                            &baked,
                            epoch,
                            settings.tail_max_dim,
                        );
                        apply_baked_spec(&mut spec, &baked);
                        ready.image_specs.push(ReadyImage {
                            id,
                            handle,
                            spec,
                            replace,
                            bcn: Some(baked),
                            mip_info,
                            bcn_meta: Some(meta),
                            transition: None,
                        });
                        continue;
                    }
                    Ok(BcnWorkOutcome::CacheMiss) => {}
                }
            }
        }

        // 尚未烘焙就绪：按距相机优先级提交后台池（开启 Mip 流送时优先上传低清尾部，秒出色彩）
        let workers = state
            .bcn_workers
            .get_or_insert_with(BcnWorkerPool::open_default);
        if bcn_submits < MAX_NEW_RGBA_SUBMITS_PER_FRAME
            && workers.in_flight_count() < MAX_BCN_IN_FLIGHT
        {
            let dist = scan.image_min_dist.get(&id).copied().unwrap_or(0.0);
            let priority = 10 + (dist.clamp(0.0, 900.0) as u32);
            let (target_base_mip, tail_max_dim) = if settings.mip_streaming_enabled {
                (None, settings.tail_max_dim)
            } else {
                (Some(0), 0)
            };
            if workers.submit_rgba(
                id,
                epoch,
                priority,
                role,
                image.width(),
                image.height(),
                pixels,
                target_base_mip,
                tail_max_dim,
            ) {
                bcn_submits += 1;
            }
        }
        ready.pending_images += 1;
        data.readiness.mark_pending_image(id);
        ready.marked_images.insert(id);
    }

    // —— 3. 贴图渐进式 Mipmap 升降级调度（降级省显存优先，再按距相机近→远升高清）——
    schedule_mip_transitions(data, state, &settings, cam_pos, &mut tracker, &mut ready);

    ready.prep_ms = tracker.elapsed_ms();
    ready
}

/// 扫描已驻留的可流送贴图，驱动「低清尾部 → 高清 Mip 0」无缝升级与「超预算 → 低清尾部」降级。
fn schedule_mip_transitions(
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

        // 检查后台池是否已把目标 Mip 区间读好
        let has_matching = state.ready_bcn.get(&id).is_some_and(|entry| {
            entry.image_epoch == meta.image_epoch
                && match &entry.outcome {
                    Ok(BcnWorkOutcome::CacheHit(b) | BcnWorkOutcome::Baked(b)) => {
                        b.base_mip == desired_mip
                    }
                    Ok(BcnWorkOutcome::CacheMiss) => true,
                    Err(_) => false,
                }
        });

        if has_matching {
            // 降级只占几 KB 却能立刻省下几 MB 显存，不受单帧字节上限拦截，但受张数上限控制
            let allowed = if is_downgrade {
                !settings.enabled
                    || tracker.total_taken() == 0
                    || settings.max_images_per_frame == 0
                    || tracker.images < settings.max_images_per_frame
            } else {
                tracker.can_take_image()
            };
            if !allowed {
                ready.deferred = true;
                continue;
            }
            if let Some(entry) = state.ready_bcn.remove(&id) {
                match entry.outcome {
                    Ok(BcnWorkOutcome::CacheHit(baked)) => {
                        let bytes = baked.total_bytes();
                        tracker.note_image(bytes);
                        let mut spec = ImageSpec {
                            width: baked.width,
                            height: baked.height,
                            format: baked.format,
                            mip_levels: baked.mip_levels,
                            sampler: meta.sampler.clone(),
                        };
                        let (mip_info, updated_meta) = build_bcn_tracking(
                            &meta.handle,
                            entry.cache_key,
                            entry.role,
                            &meta.sampler,
                            &baked,
                            meta.image_epoch,
                            settings.tail_max_dim,
                        );
                        apply_baked_spec(&mut spec, &baked);
                        ready.image_specs.push(ReadyImage {
                            id,
                            handle: meta.handle,
                            spec,
                            replace: true,
                            bcn: Some(baked),
                            mip_info,
                            bcn_meta: Some(updated_meta),
                            transition: Some(transition),
                        });
                        continue;
                    }
                    Ok(BcnWorkOutcome::Baked(baked)) => {
                        let bytes = baked.total_bytes();
                        tracker.note_image(bytes);
                        let mut spec = ImageSpec {
                            width: baked.width,
                            height: baked.height,
                            format: baked.format,
                            mip_levels: baked.mip_levels,
                            sampler: meta.sampler.clone(),
                        };
                        let (mip_info, updated_meta) = build_bcn_tracking(
                            &meta.handle,
                            entry.cache_key,
                            entry.role,
                            &meta.sampler,
                            &baked,
                            meta.image_epoch,
                            settings.tail_max_dim,
                        );
                        apply_baked_spec(&mut spec, &baked);
                        ready.image_specs.push(ReadyImage {
                            id,
                            handle: meta.handle,
                            spec,
                            replace: true,
                            bcn: Some(baked),
                            mip_info,
                            bcn_meta: Some(updated_meta),
                            transition: Some(transition),
                        });
                        continue;
                    }
                    Ok(BcnWorkOutcome::CacheMiss) => {
                        // 磁盘缓存被外部删掉时回退从源像素重烤
                        if let Some(image) = data.image_assets.get(&meta.handle)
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
    ledger: &crate::scene::InstanceLedger,
    std_materials: &Assets<StandardMaterial>,
    cam_pos: Vec3,
) -> HashMap<AssetId<Image>, f32> {
    let mut mat_dist: HashMap<AssetId<StandardMaterial>, f32> = HashMap::new();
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
    handle: &Handle<Image>,
    cache_key: u64,
    role: crate::driver::assets::TextureRole,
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
        handle: handle.clone(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_budget_enforces_limits_but_prevents_single_asset_starvation() {
        let settings = UploadBudgetSettings {
            enabled: true,
            max_frame_ms: 100.0,
            max_bytes_per_frame: 1024,
            max_meshes_per_frame: 2,
            max_images_per_frame: 1,
            mip_streaming_enabled: true,
            tail_max_dim: 128,
        };
        let mut tracker = FrameBudgetTracker::new(settings);
        // 首项即使超出字节预算也必须放行，防超大资产饿死
        assert!(tracker.can_take_mesh());
        tracker.note_mesh(4096);
        // 放行 1 项且已超字节上限后，后续项必须顺延到下一帧
        assert!(!tracker.can_take_mesh());
        assert!(!tracker.can_take_image());

        // 关闭预算门控时始终放行
        let mut unbounded = FrameBudgetTracker::new(UploadBudgetSettings {
            enabled: false,
            ..settings
        });
        unbounded.note_mesh(100_000_000);
        assert!(unbounded.can_take_mesh());
        assert!(unbounded.can_take_image());
    }
}
