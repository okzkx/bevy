use std::collections::HashSet;

use bevy::{asset::AssetId, ecs::error::BevyError, prelude::*};

use crate::{
    common::error_syntax::{OptionTierExt, ResultTierExt},
    render::{
        instance_abi::OBJECT_RECORD_SIZE,
        sampler_key,
        transfer_abi::{block_bytes, StagingCopy, StagingImageCopy, UploadBatch},
        ConvertedMesh, GpuImage, MeshSlot, PoolRange,
    },
};

use super::prepare::ReadyAssets;
use super::row_scan::RowScan;
use super::{UploadData, UploadState};

/// 容量保证 → 建图 → 排批 → 一次 transfer 提交 → 驻留登记与槽位发布 → 销账与计量。
pub(super) fn upload_batch(
    data: &mut UploadData,
    scan: &RowScan,
    ready: ReadyAssets,
    state: &mut UploadState,
) -> Result<(), BevyError> {
    let UploadData {
        image_assets,
        ledger,
        invalidations,
        readiness,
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
    // 跨族设备走 CONCURRENT 双族(与池相同)
    let image_sharing = ctx.sharing_families();
    let mut gpu_images: Vec<(AssetId<Image>, GpuImage)> = Vec::with_capacity(image_specs.len());
    for (id, _, spec, _, _) in &image_specs {
        let g = GpuImage::create(
            &ctx.device,
            &ctx.instance,
            ctx.physical_device,
            ctx.memory_contract(),
            spec,
            &image_sharing,
        )
        .or_fatal("贴图创建失败,上传链无法继续")?;
        gpu_images.push((*id, g));
    }
    // 排批:staging 连续排布(网格两段 + 每贴图一段 + 对象记录);池区间分配必在
    // ensure_capacity 之后,否则会写越界。贴图只排 level 0(RGBA8 两档 4B/texel),mip 链
    // 其余层级由提交内 blit 生成
    let image_bytes: u64 = image_specs
        .iter()
        .map(|(_, _, spec, _, bcn)| match bcn {
            Some(baked) => baked.total_bytes(),
            None => u64::from(spec.width) * u64::from(spec.height) * 4,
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
    for ((id, handle, spec, _, bcn), (_, gpu)) in image_specs.iter().zip(&gpu_images) {
        if let Some(baked) = bcn {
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
                width: spec.width,
                height: spec.height,
                mip_levels: gpu.mip_levels(),
                format: spec.format,
            });
            continue;
        }
        // RGBA8 未压缩直通：上一阶段已验 Some，取不到是状态矛盾
        let image = image_assets
            .get(handle)
            .ok_or_fatal(format!("贴图 {id:?} 在规格映射与排批之间消失,状态矛盾"))?;
        let bytes = image
            .data
            .as_ref()
            .ok_or_fatal(format!("贴图 {id:?} 像素数据消失,状态矛盾"))?;
        let level0_bytes = u64::from(spec.width) * u64::from(spec.height) * 4;
        (bytes.len() as u64 >= level0_bytes)
            .then_some(())
            .ok_or_fatal(format!(
                "贴图 {id:?} 数据 {}B 不足 level 0 {level0_bytes}B,资产形状矛盾",
                bytes.len()
            ))?;
        let src_offset = staging.len() as u64;
        staging.extend_from_slice(&bytes[..level0_bytes as usize]);
        image_uploads.push(StagingImageCopy {
            image: gpu.image(),
            src_offset,
            width: spec.width,
            height: spec.height,
            // 实际建成级数(blit 能力降级后的值,与 view 层级同源)
            mip_levels: gpu.mip_levels(),
            format: spec.format,
        });
    }
    // 对象记录按实例槽定址拷进对象表。读侧由图形提交在 ALL_COMMANDS 等本批票据保护;
    // 写侧由"槽位只来自 bump 或排空点归还"保证无竞态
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
    // 跨族内存可见性不靠 release/acquire 成对:图像与池一样走 CONCURRENT 双族共享,
    // 批次的图像收尾是纯布局转换,可见性由图形提交等票据信号量收口(见
    // render/frame/record.rs 提交段注释)。
    // 一次合批 = 一个 staging 范围 + 一次 transfer 提交;staging 非空必有提交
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
    // 驻留登记只在提交成功之后。持失效凭据的身份走 replace 换条目(旧区间进停尸房,
    // 排空后归还),其余走 commit 严格登记(重复登记按编排 bug 报错)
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
            // 换内容：旧 BLAS 排销毁（地址随整表重写失效），新 BLAS 下一轮 flush 重扫排建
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
    // 新驻留/换内容的资产可能成为某行的锚档：下一轮 flush 重扫排建 BLAS
    if !committed_meshes.is_empty() {
        state.blas_dirty = true;
    }
    // 槽位发布:提交成功后分槽(采样器按功能键去重)并随驻留登记。发布失败 = 槽容量
    // 耗尽,致命退出,不静默截断。
    // 坑:换内容必须"新槽发布 + 旧槽延迟回收",原槽重写对在飞 draw 不安全(UAB 不允许
    // 覆盖仍被未完成命令使用的描述符)
    // mip 链计数只算 blit 生成的未压缩图；BCn 图的链是烘焙预生成,单独计量（1:1 zip 消除 O(N²) 查找）
    let bcn_count = image_specs.iter().filter(|(.., bcn)| bcn.is_some()).count();
    let mip_chained = gpu_images
        .iter()
        .zip(&image_specs)
        .filter(|((_, gpu), (.., bcn))| gpu.mip_levels() > 1 && bcn.is_none())
        .count();
    let mut sampler_slots_hit = HashSet::new();
    let mut replaced_images = 0usize;
    let mut gpu_iter = gpu_images.into_iter();
    for (id, _, spec, replace, _) in &image_specs {
        let Some((gid, gpu)) = gpu_iter.next() else {
            return Err(crate::common::error_syntax::fatal(
                format!("贴图 {id:?} 缺席建图结果，状态矛盾"),
                crate::common::error::VulkanError::Contract("gpu_images 长度不足".into()),
            ));
        };
        if *id != gid {
            // 传输批已在飞：失败前把当前及剩余在飞贴图送入延迟回收账，防止提前销毁在用图像。
            image_cache.defer_destroy(gpu, ticket);
            for (_, rem) in gpu_iter {
                image_cache.defer_destroy(rem, ticket);
            }
            return Err(crate::common::error_syntax::fatal(
                format!("贴图 {id:?} 与建图结果 {gid:?} 错位,状态矛盾"),
                crate::common::error::VulkanError::Contract("贴图发布顺序错位".into()),
            ));
        }
        let slots = match tables.publish(gpu.view(), &sampler_key(&spec.sampler)) {
            Ok(slots) => slots,
            Err(err) => {
                image_cache.defer_destroy(gpu, ticket);
                for (_, rem) in gpu_iter {
                    image_cache.defer_destroy(rem, ticket);
                }
                return Err(crate::common::error_syntax::fatal(
                    format!("贴图 {id:?} 槽位发布失败,上传链无法继续"),
                    err,
                ));
            }
        };
        if *replace {
            replaced_images += 1;
        }
        sampler_slots_hit.insert(slots.sampler);
        image_cache.swap_commit(*id, gpu, ticket, slots, tables);
    }
    // 成功的身份销账:失效凭据消费,pending 身份到货出账(等待帧数计入到货计量)。
    // 未成功(未到货/被拒)的保留,行保持脏标下帧重试；LOD 档位到货合并为单趟 O(N) 标脏。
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
    for (id, ..) in &image_specs {
        invalidations.consume_image(*id);
        readiness.arrive_image(*id);
    }
    // 帧末对账:仍被引用的 pending 身份等待 +1,失去引用的出账计取消
    readiness.reconcile(&marked_meshes, &marked_images);
    let srgb_count = image_specs
        .iter()
        .filter(|(_, _, spec, ..)| spec.srgb_role())
        .count();
    // 计量:对象记录字节并入批次字节,槽位读数单独报
    let batch_bytes = vertex_bytes + index_bytes + image_bytes + record_bytes;
    let stats = &mut ledger.stats;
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
         + 贴图 {} 张(其中换内容重传 {replaced_images},{image_bytes}B,sRGB 角色 {srgb_count} / 线性 {},mip 链 {mip_chained} 张,BCn 直通 {bcn_count} 张)\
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
    Ok(())
}
