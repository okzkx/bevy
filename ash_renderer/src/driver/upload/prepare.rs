//! 上传批次准备与分帧预算裁剪：消费 `RowScan` 的网格与新贴图清单，按时间/字节/数量预算
//! 准备本帧待上传资产，并委托 [`super::mip_schedule`] 调度已驻留贴图的 Mipmap 渐进升降级。

use std::collections::HashSet;
use std::time::Instant;

use bevy::{asset::AssetId, image::Image, prelude::*};

use crate::driver::assets::{BakedBcn, BcnWorkOutcome, BcnWorkerPool};
use crate::render::{convert_mesh, image_spec, ConvertedMesh, ImageMipInfo, ImageSpec};
use crate::scene::UploadBudgetSettings;

use super::mip_schedule::{build_bcn_ready_image, schedule_mip_transitions, MAX_BCN_IN_FLIGHT};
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

/// 分帧预算状态追踪器（保证每帧至少放行 1 项避免单个超大资产饿死）。
pub(super) struct FrameBudgetTracker {
    started: Instant,
    settings: UploadBudgetSettings,
    bytes: u64,
    meshes: usize,
    images: usize,
}

impl FrameBudgetTracker {
    pub(super) fn new(settings: UploadBudgetSettings) -> Self {
        Self {
            started: Instant::now(),
            settings,
            bytes: 0,
            meshes: 0,
            images: 0,
        }
    }

    pub(super) fn total_taken(&self) -> usize {
        self.meshes + self.images
    }

    pub(super) fn elapsed_ms(&self) -> f32 {
        self.started.elapsed().as_secs_f32() * 1000.0
    }

    /// 通用时间/字节预算是否已触线（至少放行 1 项以防超大单资产永久饿死）。
    fn time_or_bytes_exhausted(&self) -> bool {
        if !self.settings.enabled || self.total_taken() == 0 {
            return false;
        }
        let time_hit =
            self.settings.max_frame_ms > 0.0 && self.elapsed_ms() >= self.settings.max_frame_ms;
        let bytes_hit = self.settings.max_bytes_per_frame > 0
            && self.bytes >= self.settings.max_bytes_per_frame;
        time_hit || bytes_hit
    }

    pub(super) fn can_take_mesh(&self) -> bool {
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

    pub(super) fn can_take_image(&self) -> bool {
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

    /// 降级回低清尾部只占几 KB 却立即释放数 MB 显存，仅受单帧张数上限约束。
    pub(super) fn can_take_downgrade(&self) -> bool {
        !self.settings.enabled
            || self.total_taken() == 0
            || self.settings.max_images_per_frame == 0
            || self.images < self.settings.max_images_per_frame
    }

    pub(super) fn note_mesh(&mut self, bytes: u64) {
        self.meshes += 1;
        self.bytes = self.bytes.saturating_add(bytes);
    }

    pub(super) fn note_image(&mut self, bytes: u64) {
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

    prepare_fresh_meshes(data, scan, state, &mut tracker, &mut ready);
    prepare_fresh_images(data, scan, state, &settings, &mut tracker, &mut ready);
    schedule_mip_transitions(data, state, &settings, cam_pos, &mut tracker, &mut ready);

    ready.prep_ms = tracker.elapsed_ms();
    ready
}

/// 1. 网格腿（已按距相机由近到远排序）：转换并按预算裁入本帧批次。
fn prepare_fresh_meshes(
    data: &mut UploadData,
    scan: &mut RowScan,
    state: &mut UploadState,
    tracker: &mut FrameBudgetTracker,
    ready: &mut ReadyAssets,
) {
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
}

/// 2. 新贴图腿（优先低清尾部保底，后台异步烘焙不阻塞主线程）。
fn prepare_fresh_images(
    data: &mut UploadData,
    scan: &mut RowScan,
    state: &mut UploadState,
    settings: &UploadBudgetSettings,
    tracker: &mut FrameBudgetTracker,
    ready: &mut ReadyAssets,
) {
    let mut bcn_submits = 0usize;
    let fresh_images = std::mem::take(&mut scan.fresh_images);
    for (id, handle, replace) in fresh_images {
        let Some(image) = data.image_assets.get(&handle) else {
            ready.pending_images += 1;
            data.readiness.mark_pending_image(id);
            ready.marked_images.insert(id);
            continue;
        };
        let spec = match image_spec(image) {
            Ok(spec) => spec,
            Err(e) => {
                if state.warned_images.insert(id) {
                    warn!("贴图 {id:?} 规格拒绝({e}),本步不采样该资产,帧循环照常");
                }
                data.readiness.expel_image(id);
                continue;
            }
        };

        // 无压缩角色或无 CPU 像素时走 RGBA8 直通上传
        let (Some(&role), Some(pixels)) = (scan.image_roles.get(&id), image.data.as_ref()) else {
            let track_bytes = !scan.image_roles.contains_key(&id);
            if !tracker.can_take_image() {
                ready.deferred = true;
                if track_bytes && data.readiness.is_pending_image(id) {
                    ready.marked_images.insert(id);
                }
                continue;
            }
            state.bcn_passthrough += 1;
            if track_bytes {
                tracker.note_image(u64::from(spec.width) * u64::from(spec.height) * 4);
            }
            ready.image_specs.push(passthrough_ready_image(id, handle, spec, replace));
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
                        ready.image_specs.push(build_bcn_ready_image(
                            id,
                            handle,
                            spec,
                            replace,
                            entry.cache_key,
                            entry.role,
                            baked,
                            epoch,
                            settings.tail_max_dim,
                            None,
                            tracker,
                        ));
                        continue;
                    }
                    Ok(BcnWorkOutcome::Baked(baked)) => {
                        state.bcn_baked += 1;
                        ready.image_specs.push(build_bcn_ready_image(
                            id,
                            handle,
                            spec,
                            replace,
                            entry.cache_key,
                            entry.role,
                            baked,
                            epoch,
                            settings.tail_max_dim,
                            None,
                            tracker,
                        ));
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
}

fn passthrough_ready_image(
    id: AssetId<Image>,
    handle: Handle<Image>,
    spec: ImageSpec,
    replace: bool,
) -> ReadyImage {
    let mip_info = ImageMipInfo {
        resident_base_mip: 0,
        full_width: spec.width,
        full_height: spec.height,
        full_mip_levels: spec.mip_levels,
        tail_base_mip: 0,
    };
    ReadyImage {
        id,
        handle,
        spec,
        replace,
        bcn: None,
        mip_info,
        bcn_meta: None,
        transition: None,
    }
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
