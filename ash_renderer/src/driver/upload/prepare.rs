use std::collections::HashSet;

use bevy::{asset::AssetId, image::Image, prelude::*};

use crate::driver::assets::{bake_with_alpha, cache_key, has_alpha, BakeError, BakedBcn, BcnCache};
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

/// 转换/规格映射:未到货 → pending 记账(身份 → 等待帧数,跨帧累计);拒绝 → 进 failed
/// 集不再重试。
///
/// 坑:expel 必须在日志去重之外——拒绝每次都要记账,否则"拒绝 → Modified 复活 → 再拒绝"
/// 第二次不进 failed 集,脏行无限重试。warned 集只管日志一次一资产。
pub(super) fn prepare_assets(
    data: &mut UploadData,
    scan: &mut RowScan,
    state: &mut UploadState,
) -> ReadyAssets {
    let UploadData {
        meshes,
        image_assets,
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
                Ok(mut spec) => match bcn_direct(state, scan, id, image) {
                    Err(e) => {
                        if state.warned_images.insert(id) {
                            warn!("贴图 {id:?} BCn 烘焙拒绝({e}),本步不采样该资产,帧循环照常");
                        }
                        readiness.expel_image(id);
                    }
                    Ok(outcome) => {
                        let bcn = match outcome {
                            BcnOutcome::CacheHit(baked) => {
                                state.bcn_cache_hits += 1;
                                Some(baked)
                            }
                            BcnOutcome::Baked(baked) => {
                                state.bcn_baked += 1;
                                Some(baked)
                            }
                            BcnOutcome::Passthrough => {
                                state.bcn_passthrough += 1;
                                None
                            }
                        };
                        if let Some(baked) = &bcn {
                            // 规格换 BCn：格式/补后尺寸/预烘焙级数全部来自烘焙产物
                            spec.format = baked.format;
                            spec.width = baked.width;
                            spec.height = baked.height;
                            spec.mip_levels = baked.mip_levels;
                        }
                        ready.image_specs.push((id, handle, spec, replace, bcn));
                    }
                },
            },
        }
    }
    ready
}

/// BCn 路由结果：缓存命中 / 现烤 / RGBA8 直通。
enum BcnOutcome {
    CacheHit(BakedBcn),
    Baked(BakedBcn),
    Passthrough,
}

/// BCn 直通判定与烘焙：贴图登记了压缩角色才进这条路径——查磁盘缓存，未命中
/// 现烤并写回。`Passthrough` = 无角色/角色不压缩（走 RGBA8 现行路径）；
/// `Err` = 烘焙拒绝（数据形状矛盾，调用方按规格拒绝处理）。
fn bcn_direct(
    state: &mut UploadState,
    scan: &RowScan,
    id: AssetId<Image>,
    image: &Image,
) -> Result<BcnOutcome, BakeError> {
    let Some(&role) = scan.image_roles.get(&id) else {
        return Ok(BcnOutcome::Passthrough);
    };
    let Some(data) = image.data.as_ref() else {
        return Ok(BcnOutcome::Passthrough); // 无像素数据交给规格映射拒绝
    };
    let alpha = has_alpha(data);
    if role.target_format(alpha).is_none() {
        return Ok(BcnOutcome::Passthrough); // 该角色未配压缩格式
    }
    let cache = state.bcn_cache.get_or_insert_with(BcnCache::open);
    let key = cache_key(role, data, image.width(), image.height());
    if let Some(baked) = cache.load(key) {
        return Ok(BcnOutcome::CacheHit(baked));
    }
    let baked = bake_with_alpha(role, data, image.width(), image.height(), alpha)?;
    if let Err(e) = cache.store(key, &baked) {
        warn!("贴图 {id:?} BCn 缓存写回失败({e}),本次现烤直用不落盘");
    }
    Ok(BcnOutcome::Baked(baked))
}
