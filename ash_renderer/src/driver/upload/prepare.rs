use std::collections::HashSet;

use bevy::{asset::AssetId, image::Image, prelude::*};

use crate::driver::assets::{BakedBcn, BcnWorkOutcome, BcnWorkerPool};
use crate::render::{convert_mesh, image_spec, ConvertedMesh, ImageSpec};

use super::row_scan::RowScan;
use super::{UploadData, UploadState};

/// 待上传贴图条目：(身份, 句柄, 规格, 是否换条目重传, 块压缩直通产物)。
pub(super) type ReadyImage = (
    AssetId<Image>,
    Handle<Image>,
    ImageSpec,
    bool,
    Option<BakedBcn>,
);

/// 转换/规格映射的产物。
#[derive(Default)]
pub(super) struct ReadyAssets {
    /// (身份, 转换结果, 是否换条目重传)
    pub(super) converted: Vec<(AssetId<Mesh>, ConvertedMesh, bool)>,
    /// 尾位 Some = 块压缩直通（BCn 块数据已就绪，排批全链连排）。
    pub(super) image_specs: Vec<ReadyImage>,
    pub(super) pending_meshes: usize,
    pub(super) pending_images: usize,
    pub(super) marked_meshes: HashSet<AssetId<Mesh>>,
    pub(super) marked_images: HashSet<AssetId<Image>>,
}

/// 转换/规格映射：未到货或后台 BCn 烘焙中 → pending 记账（跨帧重试，不阻塞主线程）；
/// 拒绝 → 进 failed 集不再重试。
///
/// 坑：expel 必须在日志去重之外——拒绝每次都要记账，否则"拒绝 → Modified 复活 → 再拒绝"
/// 第二次不进 failed 集，脏行无限重试。warned 集只管日志一次一资产。
pub(super) fn prepare_assets(
    data: &mut UploadData,
    scan: &mut RowScan,
    state: &mut UploadState,
) -> ReadyAssets {
    // 非阻塞收割后台 BCn 工作池已完成的产物
    if let Some(workers) = state.bcn_workers.as_mut() {
        for res in workers.drain_ready() {
            state
                .ready_bcn
                .insert(res.id, (res.image_epoch, res.outcome));
        }
    }
    let UploadData {
        meshes,
        image_assets,
        invalidations,
        readiness,
        ..
    } = data;
    let mut ready = ReadyAssets::default();
    for (id, handle, replace) in scan.fresh_meshes.drain(..) {
        match meshes.get(&handle) {
            None => {
                ready.pending_meshes += 1;
                readiness.mark_pending_mesh(id);
                ready.marked_meshes.insert(id);
            }
            Some(mesh) => match convert_mesh(mesh) {
                Ok(c) => ready.converted.push((id, c, replace)),
                Err(e) => {
                    if state.warned.insert(id) {
                        warn!("mesh {id:?} 转换拒绝({e}),本步不绘制该资产,帧循环照常");
                    }
                    readiness.expel_mesh(id);
                }
            },
        }
    }
    for (id, handle, replace) in std::mem::take(&mut scan.fresh_images) {
        match image_assets.get(&handle) {
            None => {
                ready.pending_images += 1;
                readiness.mark_pending_image(id);
                ready.marked_images.insert(id);
            }
            Some(image) => match image_spec(image) {
                Err(e) => {
                    if state.warned_images.insert(id) {
                        warn!("贴图 {id:?} 规格拒绝({e}),本步不采样该资产,帧循环照常");
                    }
                    readiness.expel_image(id);
                }
                Ok(mut spec) => {
                    let Some(&role) = scan.image_roles.get(&id) else {
                        state.bcn_passthrough += 1;
                        ready.image_specs.push((id, handle, spec, replace, None));
                        continue;
                    };
                    let Some(pixels) = image.data.as_ref() else {
                        state.bcn_passthrough += 1;
                        ready.image_specs.push((id, handle, spec, replace, None));
                        continue;
                    };
                    let epoch = invalidations.image_epoch(id);
                    if let Some((done_epoch, outcome)) = state.ready_bcn.remove(&id)
                        && done_epoch == epoch
                    {
                        match outcome {
                            Err(e) => {
                                if state.warned_images.insert(id) {
                                    warn!(
                                        "贴图 {id:?} BCn 烘焙拒绝({e}),本步不采样该资产,帧循环照常"
                                    );
                                }
                                readiness.expel_image(id);
                                continue;
                            }
                            Ok(BcnWorkOutcome::CacheHit(baked)) => {
                                state.bcn_cache_hits += 1;
                                apply_baked_spec(&mut spec, &baked);
                                ready
                                    .image_specs
                                    .push((id, handle, spec, replace, Some(baked)));
                                continue;
                            }
                            Ok(BcnWorkOutcome::Baked(baked)) => {
                                state.bcn_baked += 1;
                                apply_baked_spec(&mut spec, &baked);
                                ready
                                    .image_specs
                                    .push((id, handle, spec, replace, Some(baked)));
                                continue;
                            }
                            Ok(BcnWorkOutcome::CacheMiss) => {}
                        }
                    }
                    // 尚未烘焙就绪：提交后台线程池（同图同代数自动去重），本帧不阻塞主线程
                    let workers = state
                        .bcn_workers
                        .get_or_insert_with(BcnWorkerPool::open_default);
                    workers.submit_rgba(
                        id,
                        epoch,
                        10,
                        role,
                        image.width(),
                        image.height(),
                        pixels,
                        Some(0),
                        0,
                    );
                    ready.pending_images += 1;
                    readiness.mark_pending_image(id);
                    ready.marked_images.insert(id);
                }
            },
        }
    }
    ready
}

fn apply_baked_spec(spec: &mut ImageSpec, baked: &BakedBcn) {
    spec.format = baked.format;
    spec.width = baked.width;
    spec.height = baked.height;
    spec.mip_levels = baked.mip_levels;
}
