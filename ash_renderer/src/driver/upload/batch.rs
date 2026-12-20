use std::collections::HashSet;

use bevy::{asset::AssetId, ecs::error::BevyError, prelude::*};

use crate::{
    common::error_syntax::{OptionTierExt, ResultTierExt},
    render::{
        instance_abi::OBJECT_RECORD_SIZE,
        sampler_abi::sampler_key,
        transfer_abi::{block_bytes, StagingCopy, StagingImageCopy, UploadBatch},
        ConvertedMesh, GpuImage, MeshSlot, PoolRange,
    },
};

use super::prepare::{MipTransitionKind, ReadyAssets};
use super::row_scan::RowScan;
use super::{UploadData, UploadState};

/// 容量保证 → 建图 → 排批 → 一次 transfer 提交 → 驻留登记与槽位发布 → 销账与计量。
/// 返回本批实际上传的 staging 字节数。
pub(super) fn upload_batch(
    data: &mut UploadData,
    scan: &RowScan,
    ready: ReadyAssets,
    state: &mut UploadState,
) -> Result<u64, BevyError> {
    let UploadData {
        std_materials,
        image_assets,
        ledger,
        invalidations,
        readiness,
        mip_stats,
        instance_table,
        lod_groups,
        ctx,
        frames,
        pool,
        image_cache,
        tables,
        uploader,
        ray,
        ..
    } = data;
    let ReadyAssets {
        converted,
        image_specs,
        pending_meshes,
        pending_images,
        marked_meshes,
        marked_images,
        ..
    } = ready;
    let staged_records = &scan.staged_records;
    // 容量保证:初次懒建或维护迁移,迁移销毁旧池前要等"图形最后使用"
    let (vertex_bytes, index_bytes) = converted.iter().fold((0u64, 0u64), |(v, i), (_, c, _)| {
        (v + c.vertices.len() as u64, i + c.indices.len() as u64)
    });
    pool.ensure_capacity(uploader, vertex_bytes, index_bytes, &mut || {
        frames.wait_all_inflight()
    })
    .or_fatal("池容量保证失败,上传链无法继续")?;
    let vertex_buffer = pool
        .vertex_buffer()
        .ok_or_fatal("容量保证后顶点池仍缺席,状态矛盾")?;
    let index_buffer = pool
        .index_buffer()
        .ok_or_fatal("容量保证后索引池仍缺席,状态矛盾")?;
    // 建图先于排批(拷贝目标必须已存在);之后失败时局部变量随返回 Drop,不留半建对象。
    let image_sharing = ctx.sharing_families();
    let mut gpu_images: Vec<(AssetId<Image>, GpuImage)> = Vec::with_capacity(image_specs.len());
    for item in &image_specs {
        let g = GpuImage::create(
            &ctx.device,
            &ctx.instance,
            ctx.physical_device,
            ctx.memory_contract(),
            &item.spec,
            &image_sharing,
        )
        .or_fatal("贴图创建失败,上传链无法继续")?;
        gpu_images.push((item.id, g));
    }
    let image_bytes: u64 = image_specs
        .iter()
        .map(|item| match &item.bcn {
            Some(baked) => baked.total_bytes(),
            None => u64::from(item.spec.width) * u64::from(item.spec.height) * 4,
        })
        .sum();
    let mut staging = Vec::with_capacity(
        (vertex_bytes + index_bytes + image_bytes) as usize
            + staged_records.len() * OBJECT_RECORD_SIZE as usize,
    );
    let mut uploads = Vec::with_capacity(converted.len() * 2);
    let mut image_uploads = Vec::with_capacity(image_specs.len());
    let mut planned: Vec<(AssetId<Mesh>, bool, ConvertedMesh, PoolRange, PoolRange)> =
        Vec::with_capacity(converted.len());
    for (id, c, replace) in converted {
        let (vertex, index) = pool.alloc(c.vertices.len() as u64, c.indices.len() as u64);
        let v_src = staging.len() as u64;
        staging.extend_from_slice(&c.vertices);
        uploads.push(StagingCopy {
            dst: vertex_buffer.raw(),
            src_offset: v_src,
            dst_offset: vertex.offset,
            size: vertex.size,
        });
        let i_src = staging.len() as u64;
        staging.extend_from_slice(&c.indices);
        uploads.push(StagingCopy {
            dst: index_buffer.raw(),
            src_offset: i_src,
            dst_offset: index.offset,
            size: index.size,
        });
        planned.push((id, replace, c, vertex, index));
    }
    for (item, (_, gpu)) in image_specs.iter().zip(&gpu_images) {
        if let Some(baked) = &item.bcn {
            // 块压缩直通：全链或尾部子链块数据连排，offset 对齐到块字节倍数(VUID 红线)
            let bb = u64::from(block_bytes(baked.format));
            while !(staging.len() as u64).is_multiple_of(bb) {
                staging.push(0);
            }
            let src_offset = staging.len() as u64;
            staging.extend_from_slice(&baked.data);
            image_uploads.push(StagingImageCopy {
                image: gpu.image(),
                src_offset,
                width: item.spec.width,
                height: item.spec.height,
                mip_levels: gpu.mip_levels(),
                format: item.spec.format,
            });
            continue;
        }
        // RGBA8 未压缩直通：上一阶段已验 Some，取不到是状态矛盾
        let image = image_assets.get(item.id).ok_or_fatal(format!(
            "贴图 {:?} 在规格映射与排批之间消失,状态矛盾",
            item.id
        ))?;
        let bytes = image
            .data
            .as_ref()
            .ok_or_fatal(format!("贴图 {:?} 像素数据消失,状态矛盾", item.id))?;
        let level0_bytes = u64::from(item.spec.width) * u64::from(item.spec.height) * 4;
        (bytes.len() as u64 >= level0_bytes)
            .then_some(())
            .ok_or_fatal(format!(
                "贴图 {:?} 数据 {}B 不足 level 0 {level0_bytes}B,资产形状矛盾",
                item.id,
                bytes.len()
            ))?;
        let src_offset = staging.len() as u64;
        staging.extend_from_slice(&bytes[..level0_bytes as usize]);
        image_uploads.push(StagingImageCopy {
            image: gpu.image(),
            src_offset,
            width: item.spec.width,
            height: item.spec.height,
            mip_levels: gpu.mip_levels(),
            format: item.spec.format,
        });
    }
    let mut record_bytes = 0u64;
    for (slot, record) in staged_records {
        let src_offset = staging.len() as u64;
        staging.extend_from_slice(record);
        uploads.push(StagingCopy {
            dst: instance_table.object_buffer().raw(),
            src_offset,
            dst_offset: u64::from(*slot) * OBJECT_RECORD_SIZE,
            size: OBJECT_RECORD_SIZE,
        });
        record_bytes += OBJECT_RECORD_SIZE;
    }
    let batch = UploadBatch {
        staging,
        uploads,
        image_uploads,
        ..Default::default()
    };
    let ticket = uploader
        .submit_batch(batch)
        .or_fatal("transfer 提交失败,上传链无法继续(未发布票据)")?
        .ok_or_fatal("内部矛盾:staging 非空的批次未产生提交")?;

    let mut replaced_meshes = 0usize;
    let mut committed_meshes: Vec<AssetId<Mesh>> = Vec::with_capacity(planned.len());
    let planned_count = planned.len();
    for (id, replace, c, vertex, index) in planned {
        let slot = MeshSlot {
            vertex,
            index,
            vertex_count: c.vertex_count,
            index_count: c.index_count,
            local_aabb: c.local_aabb,
            ticket,
        };
        if replace {
            let _old_slot = pool.replace(id, slot);
            if let Some(ray) = ray.as_mut() {
                ray.ray_mut().retire_blas(id);
            }
            replaced_meshes += 1;
        } else {
            pool.commit(id, slot)
                .or_fatal("驻留登记失败,上传链无法继续")?;
        }
        committed_meshes.push(id);
    }
    if !committed_meshes.is_empty() {
        state.blas_dirty = true;
    }

    let bcn_count = image_specs.iter().filter(|item| item.bcn.is_some()).count();
    let mip_chained = gpu_images
        .iter()
        .zip(&image_specs)
        .filter(|((_, gpu), item)| gpu.mip_levels() > 1 && item.bcn.is_none())
        .count();
    let mut sampler_slots_hit = HashSet::new();
    let mut replaced_images = 0usize;
    let mut gpu_iter = gpu_images.into_iter();
    for item in &image_specs {
        let Some((gid, gpu)) = gpu_iter.next() else {
            return Err(crate::common::error_syntax::fatal(
                format!("贴图 {:?} 缺席建图结果，状态矛盾", item.id),
                crate::common::error::VulkanError::Contract("gpu_images 长度不足".into()),
            ));
        };
        if item.id != gid {
            image_cache.defer_destroy(gpu, ticket);
            for (_, rem) in gpu_iter {
                image_cache.defer_destroy(rem, ticket);
            }
            return Err(crate::common::error_syntax::fatal(
                format!("贴图 {:?} 与建图结果 {gid:?} 错位,状态矛盾", item.id),
                crate::common::error::VulkanError::Contract("贴图发布顺序错位".into()),
            ));
        }
        let slots = match tables.publish(gpu.view(), &sampler_key(&item.spec.sampler)) {
            Ok(slots) => slots,
            Err(err) => {
                image_cache.defer_destroy(gpu, ticket);
                for (_, rem) in gpu_iter {
                    image_cache.defer_destroy(rem, ticket);
                }
                return Err(crate::common::error_syntax::fatal(
                    format!("贴图 {:?} 槽位发布失败,上传链无法继续", item.id),
                    err,
                ));
            }
        };
        if item.replace {
            replaced_images += 1;
        }
        sampler_slots_hit.insert(slots.sampler);
        image_cache.swap_commit_with_mip(item.id, gpu, ticket, slots, item.mip_info, tables);
        if let Some(meta) = &item.bcn_meta {
            state.bcn_meta.insert(item.id, meta.clone());
        }
        match item.transition {
            Some(MipTransitionKind::Upgrade) => mip_stats.upgrades_total += 1,
            Some(MipTransitionKind::Downgrade) => mip_stats.downgrades_total += 1,
            None => {}
        }
    }

    let mut affected_lod_bases: HashSet<AssetId<Mesh>> = HashSet::new();
    for id in committed_meshes {
        invalidations.consume_mesh(id);
        readiness.arrive_mesh(id);
        if let Some(base) = lod_groups.base_of(id) {
            affected_lod_bases.insert(base);
        }
    }
    if !affected_lod_bases.is_empty() {
        let affected_entities: Vec<Entity> = ledger
            .rows()
            .filter(|(_, row)| affected_lod_bases.contains(&row.mesh.id()))
            .map(|(entity, _)| entity)
            .collect();
        for entity in affected_entities {
            ledger.mark_lod_dirty(entity);
        }
    }
    for item in &image_specs {
        invalidations.consume_image(item.id);
        readiness.arrive_image(item.id);
    }
    readiness.reconcile(&marked_meshes, &marked_images);

    let mut fresh_img_ids: HashSet<AssetId<Image>> = HashSet::new();
    for item in &image_specs {
        if item.transition.is_none() {
            fresh_img_ids.insert(item.id);
        }
    }
    let (mut alpha_mask_textures, mut emissive_textures) = (0usize, 0usize);
    if !fresh_img_ids.is_empty() {
        for (_, mat) in std_materials.iter() {
            if matches!(mat.alpha_mode, AlphaMode::Mask(_))
                && mat
                    .base_color_texture
                    .as_ref()
                    .is_some_and(|h| fresh_img_ids.contains(&h.id()))
            {
                alpha_mask_textures += 1;
            }
            if mat
                .emissive_texture
                .as_ref()
                .is_some_and(|h| fresh_img_ids.contains(&h.id()))
            {
                emissive_textures += 1;
            }
        }
    }

    let srgb_count = image_specs
        .iter()
        .filter(|item| item.spec.srgb_role())
        .count();
    let batch_bytes = vertex_bytes + index_bytes + image_bytes + record_bytes;
    let stats = &mut ledger.stats;
    stats.frame_uploaded_meshes = planned_count;
    stats.frame_staged_records = staged_records.len();
    stats.frame_uploaded_alpha_mask_textures = alpha_mask_textures;
    stats.frame_uploaded_emissive_textures = emissive_textures;
    stats.frame_uploaded_textures = image_specs.len();
    stats.upload_batches_total += 1;
    stats.upload_bytes_total += batch_bytes;
    stats.last_batch_bytes = batch_bytes;
    stats.object_slots = usize::try_from(instance_table.used_object_slots()).unwrap_or(usize::MAX);
    stats.material_slots =
        usize::try_from(instance_table.used_material_slots()).unwrap_or(usize::MAX);
    let RowScan {
        materials_pending,
        failed_settled_rows,
        ..
    } = scan;
    state.batches_uploaded += 1;
    state.meshes_uploaded += planned_count;
    state.images_uploaded += image_specs.len();
    state.records_uploaded += staged_records.len();
    state.last_ticket = ticket;
    debug!(
        "上传批次 #{ticket}:mesh {} 个(其中换内容 {replaced_meshes},顶点 {vertex_bytes}B / 索引 {index_bytes}B)\
         + 贴图 {} 张(其中换内容/换级重传 {replaced_images},{image_bytes}B,sRGB 角色 {srgb_count} / 线性 {},mip 链 {mip_chained} 张,BCn 直通 {bcn_count} 张)\
         + 对象记录 {} 条(换槽重写,{record_bytes}B);\
         槽位发布:纹理槽 {}/{}(含 fallback 0 号)、采样器槽 {} 种(本批涉及 {new_sampler});\
         实例槽 {}/{}(待回收 {})、材质槽 {}/{};\
         未到货跳过 mesh {pending_meshes} / 贴图 {pending_images}(材质缺 {materials_pending}),失败出队行 {failed_settled_rows};\
         已驻留 mesh {} / 贴图 {}",
        planned_count,
        image_specs.len(),
        image_specs.len() - srgb_count,
        staged_records.len(),
        tables.used_texture_slots(),
        tables.capacity(),
        tables.used_sampler_slots(),
        instance_table.used_object_slots(),
        instance_table.capacity_objects(),
        instance_table.graveyard_count(),
        instance_table.used_material_slots(),
        instance_table.capacity_materials(),
        pool.resident_count(),
        image_cache.resident_count(),
        new_sampler = sampler_slots_hit.len(),
    );
    Ok(batch_bytes)
}
