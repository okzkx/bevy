//! 选中实体的 GPU 渲染资源只读检查器采集：
//! 只读查询 `InstanceLedger` / `InstanceTable` / `MeshPool` / `ImageCache` / `LodGroups` /
//! `RayTracingGpu` / `VisibilityGpu`，零 Vulkan 写入、零额外显存占用。

use std::collections::HashSet;

use bevy::{asset::AssetId, material::AlphaMode, prelude::*};

use ash_common::material::AshMaterial;

use ash_render_core::{instance_abi::conservative_world_aabb, ImageCache, InstanceTable, MeshPool};
use ash_render_skeleton::{RayTracingGpu, RayTracingSettings, SlotVisibilityDiag, VisibilityGpu};
use ash_scene::{InstanceLedger, LodGroups};

/// 单实体的 GPU 渲染资源只读快照（三段：实例与通道 / 网格资产 / 贴图与去重小计）。
pub(super) struct EntityGpuResources {
    // 1. 实例与通道
    pub(super) instance_slot: Option<u32>,
    pub(super) material_slot: Option<u32>,
    pub(super) render_pass_label: &'static str,
    pub(super) emissive_gi: bool,
    pub(super) vis_diag: SlotVisibilityDiag,
    // 2. 网格资产
    pub(super) mesh_resident: bool,
    pub(super) vertex_count: u32,
    pub(super) triangle_count: u32,
    pub(super) vertex_bytes: u64,
    pub(super) index_bytes: u64,
    pub(super) world_aabb_size: Option<[f32; 3]>,
    pub(super) lod_total: u32,
    pub(super) lod_resident: u32,
    pub(super) blas_status: &'static str,
    // 3. 显存去重小计
    pub(super) unique_texture_bytes: u64,
    pub(super) asset_vram_subtotal: u64,
}

/// 单张贴图槽位的 GPU 驻留详情。
#[derive(Clone, Copy)]
pub(super) struct GpuTextureInfo {
    pub(super) tex_slot: u32,
    pub(super) sampler_slot: u32,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) full_width: u32,
    pub(super) full_height: u32,
    pub(super) format_label: &'static str,
    pub(super) mip_levels: u32,
    pub(super) resident_base_mip: u32,
    pub(super) gpu_bytes: u64,
}

pub(super) struct LedgerRowSummary {
    pub(super) instance_slot: Option<u32>,
    pub(super) mesh_id: AssetId<Mesh>,
    pub(super) material_id: AssetId<AshMaterial>,
    pub(super) model: Mat4,
}

/// 读取单张贴图的 GPU 驻留信息，并在 `seen_tex_bytes` 去重累计唯一显存字节数。
pub(super) fn query_gpu_texture_info(
    image_cache: Option<&ImageCache>,
    id: AssetId<Image>,
    seen_tex_bytes: &mut HashSet<AssetId<Image>>,
    unique_texture_bytes: &mut u64,
) -> Option<GpuTextureInfo> {
    let cache = image_cache?;
    let img = cache.image(id)?;
    let binding = cache.slots(id)?;
    let mip = cache.mip_info(id);
    let bytes = img.alloc_bytes();
    if seen_tex_bytes.insert(id) {
        *unique_texture_bytes = unique_texture_bytes.saturating_add(bytes);
    }
    Some(GpuTextureInfo {
        tex_slot: binding.texture,
        sampler_slot: binding.sampler,
        width: img.width(),
        height: img.height(),
        full_width: mip.map_or(img.width(), |m| m.full_width),
        full_height: mip.map_or(img.height(), |m| m.full_height),
        format_label: img.format_label(),
        mip_levels: img.mip_levels(),
        resident_base_mip: mip.map_or(0, |m| m.resident_base_mip),
        gpu_bytes: bytes,
    })
}

/// 采集单实体的 GPU 渲染资源只读快照（实例槽、材质槽、可见性、网格/LOD、BLAS 与去重显存）。
pub(super) fn build_gpu_resources(
    world: &World,
    ledger_row: Option<LedgerRowSummary>,
    mesh_id: Option<AssetId<Mesh>>,
    material_id: Option<AssetId<AshMaterial>>,
    mat: Option<&AshMaterial>,
    unique_texture_bytes: u64,
) -> EntityGpuResources {
    let instance_slot = ledger_row.as_ref().and_then(|r| r.instance_slot);
    let material_slot = material_id.and_then(|id| {
        world
            .get_resource::<InstanceTable>()
            .and_then(|t| t.material_slot(id))
    });
    let render_pass_label = mat.map_or("未知", |m| match m.alpha_mode {
        AlphaMode::Opaque => "不透明延迟 (GBuffer)",
        AlphaMode::Mask(_) => "镂空裁切 (GBuffer Mask)",
        _ => "透明前向 (Transparent)",
    });
    let emissive_gi = mat.is_some_and(|m| {
        m.emissive.red.max(m.emissive.green).max(m.emissive.blue) > 1e-4
            || m.emissive_texture.is_some()
    });
    let vis_diag = instance_slot
        .zip(world.get_resource::<VisibilityGpu>())
        .map(|(slot, vis)| vis.slot_visibility_diag(slot))
        .unwrap_or_default();

    let mesh_pool = world.get_resource::<MeshPool>();
    let mesh_slot = mesh_id.and_then(|id| mesh_pool.and_then(|p| p.resident(id)));
    let vertex_bytes = mesh_slot.map_or(0, |s| s.vertex.size);
    let index_bytes = mesh_slot.map_or(0, |s| s.index.size);
    let mesh_bytes = vertex_bytes.saturating_add(index_bytes);
    let world_aabb_size = mesh_slot.zip(ledger_row).map(|(slot, row)| {
        let (bmin, bmax) =
            conservative_world_aabb(&row.model, slot.local_aabb.0, slot.local_aabb.1);
        [
            (bmax[0] - bmin[0]).abs(),
            (bmax[1] - bmin[1]).abs(),
            (bmax[2] - bmin[2]).abs(),
        ]
    });

    let (lod_total, lod_resident) = mesh_id.map_or((0, 0), |id| {
        if let Some(levels) = world
            .get_resource::<LodGroups>()
            .and_then(|g| g.levels_of(id))
        {
            let mut total = 0u32;
            let mut resident = 0u32;
            for h in levels.iter().flatten() {
                total += 1;
                if mesh_pool.is_some_and(|p| p.resident(h.id()).is_some()) {
                    resident += 1;
                }
            }
            (total, resident)
        } else {
            (1, u32::from(mesh_slot.is_some()))
        }
    });

    let rt_enabled = world
        .get_resource::<RayTracingSettings>()
        .is_some_and(|s| s.enabled);
    let blas_status = if !rt_enabled || world.get_resource::<RayTracingGpu>().is_none() {
        "光追关闭或不支持"
    } else if mesh_id
        .zip(world.get_resource::<RayTracingGpu>())
        .is_some_and(|(id, rt)| rt.has_blas(id))
    {
        "就绪"
    } else {
        "待建或未建"
    };

    EntityGpuResources {
        instance_slot,
        material_slot,
        render_pass_label,
        emissive_gi,
        vis_diag,
        mesh_resident: mesh_slot.is_some(),
        vertex_count: mesh_slot.map_or(0, |s| s.vertex_count),
        triangle_count: mesh_slot.map_or(0, |s| s.index_count / 3),
        vertex_bytes,
        index_bytes,
        world_aabb_size,
        lod_total,
        lod_resident,
        blas_status,
        unique_texture_bytes,
        asset_vram_subtotal: mesh_bytes.saturating_add(unique_texture_bytes),
    }
}

/// 统计父节点整棵子树中已进入 `InstanceLedger` 的可绘节点数量。
pub(super) fn count_subtree_renderables(world: &World, root: Entity) -> usize {
    let Some(ledger) = world.get_resource::<InstanceLedger>() else {
        return 0;
    };
    let mut stack = vec![root];
    let mut visited = HashSet::new();
    let mut count = 0usize;
    while let Some(e) = stack.pop() {
        if !visited.insert(e) {
            continue;
        }
        if ledger.row(e).is_some() {
            count += 1;
        }
        if let Ok(er) = world.get_entity(e)
            && let Some(kids) = er.get::<Children>()
        {
            for child in kids.iter() {
                stack.push(child);
            }
        }
    }
    count
}
