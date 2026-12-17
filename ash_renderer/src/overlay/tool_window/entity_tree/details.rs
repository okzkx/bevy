//! 选中实体的属性快照数据结构与独占采集系统（仅在实体树页激活时由 `run_if` 门控运行）。
//!
//! 全部 GPU 账本读数均为只读查询（`InstanceLedger` / `InstanceTable` / `MeshPool` /
//! `ImageCache` / `LodGroups` / `RayTracingGpu` / `VisibilityGpu` / `LightingGpu`），
//! 零 Vulkan 写入、零额外显存占用。

use std::any::TypeId;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bevy::{
    asset::{AssetId, UntypedAssetId},
    ecs::{
        reflect::{AppTypeRegistry, ReflectComponent},
        world::EntityRef,
    },
    light::{DirectionalLight, PointLight, SpotLight},
    material::AlphaMode,
    math::{ops, EulerRot},
    pbr::{MeshMaterial3d, StandardMaterial},
    prelude::*,
    reflect::{PartialReflect, ReflectRef},
};

use ash_macros::system;

use super::thumbnails::{
    make_thumbnail, resolve_cached_thumbnail, TexturePreviewHandles, TextureThumb,
    TextureThumbnails,
};
use crate::render::{
    instance_abi::conservative_world_aabb, ImageCache, InstanceTable, LightingGpu, MeshPool,
    RayTracingGpu, RayTracingSettings, SlotVisibilityDiag, VisibilityGpu, LIGHT_FLAG_SHADOW,
    LIGHT_TYPE_SPOT,
};
use crate::scene::{InstanceLedger, LodGroups, SelectedEntity};

/// 选中实体属性快照：采集系统在实体树页激活时对选中实体产一份纯数据，属性区只渲染快照。
#[derive(Resource, Default)]
pub(in crate::overlay) struct SelectedDetails {
    pub(super) entity: Option<Entity>,
    pub(super) light_slot: Option<u32>,
    pub(super) exists: bool,
    pub(super) name: Option<String>,
    pub(super) children: Option<usize>,
    /// 若选中父容器节点，统计其整棵子树内带常驻网格的可绘节点数（与整组描边同源）。
    pub(super) subtree_renderable_count: usize,
    pub(super) mesh_name: Option<String>,
    pub(super) material_name: Option<String>,
    pub(super) material_card: Option<MaterialSummary>,
    pub(super) light_card: Option<LightSummary>,
    pub(super) gpu_resources: Option<EntityGpuResources>,
    pub(super) textures: Vec<TextureSlotRow>,
    pub(super) local: Option<TransformVals>,
    pub(super) global_translation: Option<Vec3>,
    pub(super) component_rows: Vec<ComponentRow>,
}

/// 材质摘要卡片数据。
#[derive(Clone, Copy)]
pub(super) struct MaterialSummary {
    pub(super) base_color_srgb: [f32; 4],
    pub(super) metallic: f32,
    pub(super) roughness: f32,
    pub(super) reflectance: f32,
    pub(super) emissive_rgb: [f32; 3],
    pub(super) has_emissive_tex: bool,
    pub(super) alpha_mode_label: &'static str,
    pub(super) alpha_cutoff: Option<f32>,
    pub(super) double_sided: bool,
}

/// 光源属性卡片数据（支持方向光 / 点光源 / 聚光灯 / 纯 BRP 注入局部灯槽）。
#[derive(Clone, Copy)]
pub(super) struct LightSummary {
    pub(super) kind_label: &'static str,
    pub(super) color_srgb: [f32; 3],
    pub(super) strength_label: &'static str,
    pub(super) strength_value: f32,
    pub(super) range: Option<f32>,
    pub(super) shadows_enabled: bool,
    pub(super) cone_deg: Option<(f32, f32)>,
    pub(super) world_pos: Option<[f32; 3]>,
    pub(super) light_slot: Option<u32>,
}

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

/// 贴图槽快照行。
pub(super) struct TextureSlotRow {
    pub(super) label: &'static str,
    pub(super) id: AssetId<Image>,
    pub(super) name: Option<String>,
    pub(super) thumb: Option<Arc<TextureThumb>>,
    pub(super) gpu: Option<GpuTextureInfo>,
}

/// Transform 三组量的纯数值形态。
#[derive(Clone, Copy)]
pub(super) struct TransformVals {
    pub(super) translation: [f32; 3],
    /// YXZ 欧拉角（度），与展示同口径。
    pub(super) euler_yxz_deg: [f32; 3],
    pub(super) scale: [f32; 3],
}

/// 组件清单一行：短名 + 已注册反射组件的字段只读行。
pub(super) struct ComponentRow {
    pub(super) name: String,
    pub(super) fields: Option<Vec<(String, String)>>,
}

struct LedgerRowSummary {
    instance_slot: Option<u32>,
    mesh_id: AssetId<Mesh>,
    material_id: AssetId<StandardMaterial>,
    model: Mat4,
}

type TextureSlotGet = fn(&StandardMaterial) -> &Option<Handle<Image>>;

const TEXTURE_SLOTS: &[(&str, TextureSlotGet)] = &[
    ("base_color", |m| &m.base_color_texture),
    ("emissive", |m| &m.emissive_texture),
    ("metallic_roughness", |m| &m.metallic_roughness_texture),
    ("normal", |m| &m.normal_map_texture),
    ("occlusion", |m| &m.occlusion_texture),
];

const SKIP_REFLECT: &[TypeId] = &[
    TypeId::of::<Transform>(),
    TypeId::of::<GlobalTransform>(),
    TypeId::of::<Name>(),
    TypeId::of::<Mesh3d>(),
    TypeId::of::<MeshMaterial3d<StandardMaterial>>(),
    TypeId::of::<Children>(),
    TypeId::of::<ChildOf>(),
];

/// 把字节数格式化为易读单位（B / KiB / MiB / GiB）。
#[must_use]
pub(super) fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// 属性快照采集：独占 `&mut World` 直接写资源，仅在实体树页可见且激活时运行。
#[system]
pub(in crate::overlay) fn collect_selected_details(world: &mut World) {
    let selected = world.resource::<SelectedEntity>().clone();
    let Some(entity) = selected.entity() else {
        if let Some(slot) = selected.light_slot() {
            let light_card = collect_light_slot_summary(world, slot);
            let exists = light_card.is_some();
            world.insert_resource(SelectedDetails {
                entity: None,
                light_slot: Some(slot),
                exists,
                name: Some(format!("局部光源 槽 #{slot}")),
                light_card,
                ..Default::default()
            });
            return;
        }
        world.insert_resource(SelectedDetails::default());
        return;
    };

    let mut details = SelectedDetails {
        entity: Some(entity),
        light_slot: selected.light_slot(),
        exists: true,
        ..Default::default()
    };
    let Ok(er) = world.get_entity(entity) else {
        details.exists = false;
        world.insert_resource(details);
        return;
    };

    details.name = er.get::<Name>().map(|n| n.as_str().to_owned());
    details.children = er.get::<Children>().map(|c| c.len());
    let mesh_id = er.get::<Mesh3d>().map(|m| m.0.id());
    let material_id = er
        .get::<MeshMaterial3d<StandardMaterial>>()
        .map(|m| m.0.id());
    details.light_card = collect_entity_light_summary(&er, selected.light_slot()).or_else(|| {
        selected
            .light_slot()
            .and_then(|s| collect_light_slot_summary(world, s))
    });
    if let Some(t) = er.get::<Transform>() {
        let (yaw, pitch, roll) = t.rotation.to_euler(EulerRot::YXZ);
        details.local = Some(TransformVals {
            translation: t.translation.to_array(),
            euler_yxz_deg: [yaw, pitch, roll].map(|r| r.to_degrees()),
            scale: t.scale.to_array(),
        });
    }
    details.global_translation = er.get::<GlobalTransform>().map(|g| g.translation());
    details.component_rows = component_rows(world, &er);

    let ledger_row = world
        .get_resource::<InstanceLedger>()
        .and_then(|l| l.row(entity))
        .map(|r| LedgerRowSummary {
            instance_slot: r.instance_slot,
            mesh_id: r.mesh.id(),
            material_id: r.material.id(),
            model: r.model,
        });
    let effective_mesh_id = ledger_row.as_ref().map(|r| r.mesh_id).or(mesh_id);
    let effective_mat_id = ledger_row.as_ref().map(|r| r.material_id).or(material_id);

    details.mesh_name = effective_mesh_id.and_then(|id| asset_display_name(world, id));
    details.material_name = effective_mat_id.and_then(|id| asset_display_name(world, id));
    if details.children.is_some() {
        details.subtree_renderable_count = count_subtree_renderables(world, entity);
    }

    let mat_copy = effective_mat_id.and_then(|id| {
        world
            .get_resource::<Assets<StandardMaterial>>()
            .and_then(|assets| assets.get(id))
            .cloned()
    });
    let texture_ids: Vec<(&'static str, AssetId<Image>)> = mat_copy
        .as_ref()
        .map(|mat| {
            TEXTURE_SLOTS
                .iter()
                .filter_map(|(label, get)| get(mat).as_ref().map(|h| (*label, h.id())))
                .collect()
        })
        .unwrap_or_default();

    if let Some(mat) = mat_copy.as_ref() {
        details.material_card = Some(build_material_summary(mat));
    }

    let keep: HashSet<AssetId<Image>> = texture_ids.iter().map(|(_, id)| *id).collect();
    let mut thumbs: HashMap<AssetId<Image>, Option<Arc<TextureThumb>>> = HashMap::new();
    {
        let cache = world.resource::<TextureThumbnails>();
        let images = world.get_resource::<Assets<Image>>();
        for &(_, id) in &texture_ids {
            let thumb = resolve_cached_thumbnail(&cache.0, id, || {
                images
                    .and_then(|assets| assets.get(id))
                    .and_then(make_thumbnail)
                    .map(Arc::new)
            });
            thumbs.insert(id, thumb);
        }
    }

    let mut seen_tex_bytes: HashSet<AssetId<Image>> = HashSet::new();
    let mut unique_texture_bytes = 0u64;
    let image_cache = world.get_resource::<ImageCache>();
    details.textures = texture_ids
        .into_iter()
        .map(|(label, id)| {
            let gpu = image_cache.and_then(|cache| {
                let img = cache.image(id)?;
                let binding = cache.slots(id)?;
                let mip = cache.mip_info(id);
                let bytes = img.alloc_bytes();
                if seen_tex_bytes.insert(id) {
                    unique_texture_bytes = unique_texture_bytes.saturating_add(bytes);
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
            });
            TextureSlotRow {
                label,
                id,
                name: asset_display_name(world, id),
                thumb: thumbs.get(&id).cloned().flatten(),
                gpu,
            }
        })
        .collect();

    if ledger_row.is_some() || effective_mesh_id.is_some() || effective_mat_id.is_some() {
        details.gpu_resources = Some(build_gpu_resources(
            world,
            ledger_row,
            effective_mesh_id,
            effective_mat_id,
            mat_copy.as_ref(),
            unique_texture_bytes,
        ));
    }

    {
        let mut cache = world.resource_mut::<TextureThumbnails>();
        for (id, thumb) in thumbs {
            cache.0.insert(id, thumb);
        }
        cache.0.retain(|id, _| keep.contains(id));
    }
    world
        .resource_mut::<TexturePreviewHandles>()
        .0
        .retain(|id, _| keep.contains(id));
    world.insert_resource(details);
}

fn build_material_summary(mat: &StandardMaterial) -> MaterialSummary {
    let srgba = mat.base_color.to_srgba();
    let (alpha_mode_label, alpha_cutoff) = match mat.alpha_mode {
        AlphaMode::Opaque => ("不透明 (Opaque)", None),
        AlphaMode::Mask(c) => ("镂空裁切 (Mask)", Some(c)),
        AlphaMode::Blend => ("半透明混合 (Blend)", None),
        AlphaMode::Premultiplied => ("预乘混合 (Premultiplied)", None),
        AlphaMode::Add => ("加法混合 (Add)", None),
        AlphaMode::Multiply => ("乘法混合 (Multiply)", None),
        AlphaMode::AlphaToCoverage => ("AlphaToCoverage", None),
    };
    MaterialSummary {
        base_color_srgb: [srgba.red, srgba.green, srgba.blue, srgba.alpha],
        metallic: mat.metallic,
        roughness: mat.perceptual_roughness,
        reflectance: mat.reflectance,
        emissive_rgb: [mat.emissive.red, mat.emissive.green, mat.emissive.blue],
        has_emissive_tex: mat.emissive_texture.is_some(),
        alpha_mode_label,
        alpha_cutoff,
        double_sided: mat.double_sided,
    }
}

fn collect_entity_light_summary(er: &EntityRef, light_slot: Option<u32>) -> Option<LightSummary> {
    let pos = er
        .get::<GlobalTransform>()
        .map(|g| g.translation().to_array());
    if let Some(dir) = er.get::<DirectionalLight>() {
        let srgb = dir.color.to_srgba();
        return Some(LightSummary {
            kind_label: "方向光 (Directional)",
            color_srgb: [srgb.red, srgb.green, srgb.blue],
            strength_label: "照度",
            strength_value: dir.illuminance,
            range: None,
            shadows_enabled: dir.shadow_maps_enabled,
            cone_deg: None,
            world_pos: pos,
            light_slot,
        });
    }
    if let Some(pt) = er.get::<PointLight>() {
        let srgb = pt.color.to_srgba();
        return Some(LightSummary {
            kind_label: "点光源 (Point)",
            color_srgb: [srgb.red, srgb.green, srgb.blue],
            strength_label: "光通量 (lm)",
            strength_value: pt.intensity,
            range: Some(pt.range),
            shadows_enabled: pt.shadow_maps_enabled,
            cone_deg: None,
            world_pos: pos,
            light_slot,
        });
    }
    if let Some(sp) = er.get::<SpotLight>() {
        let srgb = sp.color.to_srgba();
        return Some(LightSummary {
            kind_label: "聚光灯 (Spot)",
            color_srgb: [srgb.red, srgb.green, srgb.blue],
            strength_label: "光通量 (lm)",
            strength_value: sp.intensity,
            range: Some(sp.range),
            shadows_enabled: sp.shadow_maps_enabled,
            cone_deg: Some((sp.inner_angle.to_degrees(), sp.outer_angle.to_degrees())),
            world_pos: pos,
            light_slot,
        });
    }
    None
}

fn collect_light_slot_summary(world: &World, slot: u32) -> Option<LightSummary> {
    let record = world
        .get_resource::<LightingGpu>()?
        .clusters()
        .light_record(slot)?;
    let is_spot = record.light_type() == LIGHT_TYPE_SPOT;
    let cone_deg = is_spot.then(|| {
        let inner = ops::acos(record.cos_inner.clamp(-1.0, 1.0)).to_degrees();
        let outer = ops::acos(record.cos_outer.clamp(-1.0, 1.0)).to_degrees();
        (inner, outer)
    });
    let srgb = Color::linear_rgb(
        record.color_intensity[0].clamp(0.0, 1.0),
        record.color_intensity[1].clamp(0.0, 1.0),
        record.color_intensity[2].clamp(0.0, 1.0),
    )
    .to_srgba();
    Some(LightSummary {
        kind_label: if is_spot {
            "局部聚光灯 (BRP 槽)"
        } else {
            "局部点光源 (BRP 槽)"
        },
        color_srgb: [srgb.red, srgb.green, srgb.blue],
        strength_label: "强度",
        strength_value: record.color_intensity[3],
        range: Some(record.pos_radius[3]),
        shadows_enabled: (record.flags & LIGHT_FLAG_SHADOW) != 0,
        cone_deg,
        world_pos: Some([
            record.pos_radius[0],
            record.pos_radius[1],
            record.pos_radius[2],
        ]),
        light_slot: Some(slot),
    })
}

fn build_gpu_resources(
    world: &World,
    ledger_row: Option<LedgerRowSummary>,
    mesh_id: Option<AssetId<Mesh>>,
    material_id: Option<AssetId<StandardMaterial>>,
    mat: Option<&StandardMaterial>,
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

fn count_subtree_renderables(world: &World, root: Entity) -> usize {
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

fn asset_display_name(world: &World, id: impl Into<UntypedAssetId>) -> Option<String> {
    let server = world.get_resource::<AssetServer>()?;
    let path = server.get_path(id)?;
    match path.label() {
        Some(label) => Some(label.to_owned()),
        None => path
            .path()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned()),
    }
}

fn component_rows(world: &World, er: &EntityRef) -> Vec<ComponentRow> {
    let components = world.components();
    let registry = world.get_resource::<AppTypeRegistry>().map(|r| r.read());
    let reflected_fields = |tid: TypeId| {
        if SKIP_REFLECT.contains(&tid) {
            return None;
        }
        let rc = registry.as_ref()?.get(tid)?.data::<ReflectComponent>()?;
        Some(reflect_field_rows(rc.reflect(*er)?))
    };
    er.archetype()
        .components()
        .iter()
        .filter_map(|cid| components.get_info(*cid))
        .map(|info| ComponentRow {
            name: info.name().shortname().to_string(),
            fields: info.type_id().and_then(&reflected_fields),
        })
        .collect()
}

fn reflect_field_rows(v: &dyn PartialReflect) -> Vec<(String, String)> {
    match v.reflect_ref() {
        ReflectRef::Struct(s) => (0..s.field_len())
            .filter_map(|i| {
                let field = s.field_at(i)?;
                Some((s.name_at(i)?.to_owned(), format!("{field:?}")))
            })
            .collect(),
        _ => vec![("值".to_owned(), format!("{v:?}"))],
    }
}
