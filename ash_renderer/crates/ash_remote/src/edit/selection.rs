//! 场景点选与选中态远程协议壳：`ash_renderer/pick_at`、`selection_get`、`selection_set`。
//! 全部读写复用 `scene` 机制层统一 [`SelectedEntity`] 与 [`execute_scene_pick`]，与交互点击同源。

use std::collections::HashSet;

use bevy::{
    asset::{AssetId, UntypedAssetId},
    material::AlphaMode,
    prelude::*,
    window::{PrimaryWindow, Window},
};
use bevy_remote::{BrpError, BrpResult};
use serde::Deserialize;
use serde_json::{json, Value};

use ash_macros::system;

use ash_common::material::{AshMaterial, AshMeshMaterial};

use crate::common::params::{invalid_params, parse_params, res, res_mut};
use ash_render_base::{LightingGpu, RayTracingGpu, RayTracingSettings, VisibilityGpu};
use ash_render_core::{ImageCache, InstanceTable, MeshPool};
use ash_scene::{
    execute_scene_pick, focus_camera_on_selection, InstanceLedger, LastScenePick, LodGroups,
    PickClickSettings, ScenePickOutcome, ScenePickRequest, SelectedEntity, SelectionSource,
    CLICK_DRAG_THRESHOLD_RANGE,
};

type TextureSlotGetter = fn(&AshMaterial) -> &Option<Handle<Image>>;

const GPU_TEXTURE_SLOTS: &[(&str, TextureSlotGetter)] = &[
    ("base_color", |m| &m.base_color_texture),
    ("emissive", |m| &m.emissive_texture),
    ("metallic_roughness", |m| &m.metallic_roughness_texture),
    ("normal", |m| &m.normal_map_texture),
    ("occlusion", |m| &m.occlusion_texture),
];

/// 单槽贴图元数据中间行（供 `selection_get` 与 `entity_details` 单次扫描共享，避免重复查 `ImageCache`）。
pub(crate) struct MaterialTextureRow {
    slot: &'static str,
    id: AssetId<Image>,
    asset_id: String,
    resident: bool,
    tex_slot: Option<u32>,
    sampler_slot: Option<u32>,
    width: Option<u32>,
    height: Option<u32>,
    full_width: Option<u32>,
    full_height: Option<u32>,
    format: Option<&'static str>,
    mip_levels: Option<u32>,
    resident_base_mip: Option<u32>,
    bytes: u64,
}

impl MaterialTextureRow {
    pub(crate) fn to_json(&self, world: Option<&World>) -> Value {
        let mut obj = json!({
            "slot": self.slot,
            "asset_id": self.asset_id,
            "resident": self.resident,
            "tex_slot": self.tex_slot,
            "sampler_slot": self.sampler_slot,
            "width": self.width,
            "height": self.height,
            "full_width": self.full_width,
            "full_height": self.full_height,
            "format": self.format,
            "mip_levels": self.mip_levels,
            "resident_base_mip": self.resident_base_mip,
            "bytes": self.bytes,
        });
        if let Some(w) = world {
            obj["name"] = json!(asset_display_name(w, self.id));
        }
        obj
    }
}

pub(crate) fn asset_display_name(world: &World, id: impl Into<UntypedAssetId>) -> Option<String> {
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

/// 查询材质五槽贴图驻留态并统计去重后的显存占用字节数。
pub(crate) fn collect_material_texture_rows(
    world: &World,
    mat: &AshMaterial,
) -> (Vec<MaterialTextureRow>, u64) {
    let image_cache = world.get_resource::<ImageCache>();
    let mut rows = Vec::new();
    let mut seen_tex: HashSet<AssetId<Image>> = HashSet::new();
    let mut unique_texture_bytes = 0u64;
    for &(slot_label, getter) in GPU_TEXTURE_SLOTS {
        let Some(handle) = getter(mat).as_ref() else {
            continue;
        };
        let id = handle.id();
        let img = image_cache.and_then(|c| c.image(id));
        let binding = image_cache.and_then(|c| c.slots(id));
        let mip = image_cache.and_then(|c| c.mip_info(id));
        let bytes = img.map_or(0, |g| g.alloc_bytes());
        if seen_tex.insert(id) {
            unique_texture_bytes = unique_texture_bytes.saturating_add(bytes);
        }
        rows.push(MaterialTextureRow {
            slot: slot_label,
            id,
            asset_id: id.to_string(),
            resident: img.is_some(),
            tex_slot: binding.map(|b| b.texture),
            sampler_slot: binding.map(|b| b.sampler),
            width: img.map(|g| g.width()),
            height: img.map(|g| g.height()),
            full_width: mip.map(|m| m.full_width),
            full_height: mip.map(|m| m.full_height),
            format: img.map(|g| g.format_label()),
            mip_levels: img.map(|g| g.mip_levels()),
            resident_base_mip: mip.map(|m| m.resident_base_mip),
            bytes,
        });
    }
    (rows, unique_texture_bytes)
}

fn entity_name(world: &World, entity: Entity) -> Option<String> {
    world
        .get_entity(entity)
        .ok()
        .and_then(|er| er.get::<Name>().map(|n| n.as_str().to_owned()))
}

pub(crate) fn entity_gpu_resources_json(world: &World, entity: Entity) -> Option<Value> {
    entity_gpu_resources_json_with_textures(world, entity, None)
}

pub(crate) fn entity_gpu_resources_json_with_textures(
    world: &World,
    entity: Entity,
    precomputed: Option<(&[MaterialTextureRow], u64)>,
) -> Option<Value> {
    let er = world.get_entity(entity).ok()?;
    let ledger = world.get_resource::<InstanceLedger>();
    let row = ledger.and_then(|l| l.row(entity));
    let mesh_id = row
        .map(|r| r.mesh.id())
        .or_else(|| er.get::<Mesh3d>().map(|m| m.0.id()));
    let material_id = row.map(|r| r.material.id()).or_else(|| {
        er.get::<AshMeshMaterial>()
            .map(|m| m.0.id())
    });
    if row.is_none() && mesh_id.is_none() && material_id.is_none() {
        return None;
    }

    let instance_slot = row.and_then(|r| r.instance_slot);
    let material_slot = material_id.and_then(|id| {
        world
            .get_resource::<InstanceTable>()
            .and_then(|t| t.material_slot(id))
    });
    let mat = material_id.and_then(|id| {
        world
            .get_resource::<Assets<AshMaterial>>()
            .and_then(|a| a.get(id))
    });
    let render_pass = mat.map_or("unknown", |m| match m.alpha_mode {
        AlphaMode::Opaque => "opaque_gbuffer",
        AlphaMode::Mask(_) => "alpha_mask_gbuffer",
        _ => "transparent_forward",
    });
    let emissive_gi = mat.is_some_and(|m| {
        m.emissive.red.max(m.emissive.green).max(m.emissive.blue) > 1e-4
            || m.emissive_texture.is_some()
    });

    let mesh_pool = world.get_resource::<MeshPool>();
    let lod_groups = world.get_resource::<LodGroups>();
    let mesh_slot = mesh_id.and_then(|id| {
        let pool = mesh_pool?;
        lod_groups.map_or_else(|| pool.resident(id), |g| g.resident_mesh_slot(pool, id))
    });
    let vertex_bytes = mesh_slot.map_or(0, |s| s.vertex.size);
    let index_bytes = mesh_slot.map_or(0, |s| s.index.size);
    let mesh_bytes = vertex_bytes + index_bytes;

    let (lod_total, lod_resident) = mesh_id.map_or((0u32, 0u32), |id| {
        if let Some(levels) = lod_groups.and_then(|g| g.levels_of(id)) {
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

    let floor_anchor = world
        .get_resource::<ash_scene::LodDemand>()
        .is_some_and(|d| d.active);
    let bound_mesh_id = world
        .get_resource::<ash_scene::InstanceLedger>()
        .and_then(|l| l.row(entity))
        .and_then(|r| r.bound)
        .map(|(id, _, _)| id);
    let rt_enabled = world
        .get_resource::<RayTracingSettings>()
        .is_some_and(|s| s.enabled);
    let blas_status = if !rt_enabled || world.get_resource::<RayTracingGpu>().is_none() {
        "disabled"
    } else if mesh_id
        .zip(world.get_resource::<RayTracingGpu>())
        .is_some_and(|(id, rt)| {
            let blas_id = bound_mesh_id.unwrap_or_else(|| {
                lod_groups
                    .zip(mesh_pool)
                    .map_or(id, |(g, p)| g.blas_asset_id(p, id, floor_anchor))
            });
            rt.has_blas(blas_id)
        })
    {
        "ready"
    } else {
        "pending"
    };

    let (textures, unique_texture_bytes) = if let Some((rows, unique_bytes)) = precomputed {
        (
            rows.iter().map(|r| r.to_json(None)).collect::<Vec<_>>(),
            unique_bytes,
        )
    } else if let Some(mat) = mat {
        let (rows, unique_bytes) = collect_material_texture_rows(world, mat);
        (
            rows.iter().map(|r| r.to_json(None)).collect::<Vec<_>>(),
            unique_bytes,
        )
    } else {
        (Vec::new(), 0)
    };

    let vis_diag = instance_slot
        .zip(world.get_resource::<VisibilityGpu>())
        .map(|(slot, vis)| vis.slot_visibility_diag(slot))
        .unwrap_or_default();

    Some(json!({
        "instance_slot": instance_slot,
        "material_slot": material_slot,
        "render_pass": render_pass,
        "emissive_gi": emissive_gi,
        "visibility_diag": {
            "frustum_visible": vis_diag.frustum_visible,
            "hiz_visible": vis_diag.hiz_visible,
            "lod_level": vis_diag.lod_level,
        },
        "mesh_resident": mesh_slot.is_some(),
        "vertex_count": mesh_slot.map_or(0, |s| s.vertex_count),
        "triangle_count": mesh_slot.map_or(0, |s| s.index_count / 3),
        "vertex_bytes": vertex_bytes,
        "index_bytes": index_bytes,
        "mesh_bytes": mesh_bytes,
        "lod_total": lod_total,
        "lod_resident": lod_resident,
        "blas_status": blas_status,
        "textures": textures,
        "unique_texture_bytes": unique_texture_bytes,
        "asset_vram_subtotal_bytes": mesh_bytes.saturating_add(unique_texture_bytes),
    }))
}

fn outcome_to_json(world: &World, o: &ScenePickOutcome) -> Value {
    json!({
        "hit": o.hit,
        "method": o.method.as_str(),
        "entity": o.entity.map(|e| e.to_string()),
        "entity_bits": o.entity.map(Entity::to_bits),
        "entity_name": o.entity.and_then(|e| entity_name(world, e)),
        "light_slot": o.light_slot,
        "instance_slot": o.instance_slot,
        "distance": o.distance,
        "world_pos": o.world_pos.map(|p| [p.x, p.y, p.z]),
        "screen_pos_logical": [o.screen_pos_logical.x, o.screen_pos_logical.y],
        "viewport_logical": [o.viewport_logical.x, o.viewport_logical.y],
    })
}

pub(crate) fn selection_snapshot_json(world: &World) -> Value {
    let selected = world.get_resource::<SelectedEntity>().cloned().unwrap_or_default();
    let settings = world
        .get_resource::<PickClickSettings>()
        .copied()
        .unwrap_or_default();
    let last_pick = world.get_resource::<LastScenePick>().cloned().unwrap_or_default();
    let entity = selected.entity();
    let instance_slot = entity.and_then(|e| {
        world
            .get_resource::<InstanceLedger>()
            .and_then(|l| l.row(e))
            .and_then(|r| r.instance_slot)
    });
    json!({
        "entity": entity.map(|e| e.to_string()),
        "entity_bits": entity.map(Entity::to_bits),
        "entity_name": entity.and_then(|e| entity_name(world, e)),
        "light_slot": selected.light_slot(),
        "instance_slot": instance_slot,
        "generation": selected.generation(),
        "source": selected.source().as_str(),
        "viewport_pick_seq": selected.viewport_pick_seq(),
        "settings": {
            "max_click_drag_px": settings.max_click_drag_px,
            "auto_switch_entity_tree": settings.auto_switch_entity_tree,
        },
        "gpu_resources": entity.and_then(|e| entity_gpu_resources_json(world, e)),
        "pick_count": last_pick.pick_count,
        "last_pick": last_pick.outcome.as_ref().map(|o| outcome_to_json(world, o)),
    })
}

fn default_true() -> bool {
    true
}

/// `ash_renderer/pick_at` 参数：支持逻辑像素 `(x, y)` 或归一化视口坐标 `(u, v) ∈ [0, 1]`。
#[derive(Deserialize)]
struct PickAtParams {
    x: Option<f32>,
    y: Option<f32>,
    u: Option<f32>,
    v: Option<f32>,
    #[serde(default = "default_true")]
    apply: bool,
    #[serde(default)]
    force_cpu: bool,
}

fn resolve_pick_screen_pos(p: &PickAtParams, viewport: Vec2) -> Result<Vec2, BrpError> {
    match (p.x, p.y, p.u, p.v) {
        (Some(x), Some(y), None, None) => {
            if !x.is_finite() || !y.is_finite() {
                return Err(invalid_params("x/y 必须是有限数"));
            }
            if x < 0.0 || y < 0.0 || x > viewport.x || y > viewport.y {
                return Err(invalid_params(format!(
                    "逻辑坐标 ({x:.1}, {y:.1}) 超出当前窗口视口 ({:.1}×{:.1})",
                    viewport.x, viewport.y
                )));
            }
            Ok(Vec2::new(x, y))
        }
        (None, None, Some(u), Some(v)) => {
            if !u.is_finite() || !v.is_finite() || !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v)
            {
                return Err(invalid_params("u/v 须在 [0.0, 1.0] 范围内"));
            }
            Ok(Vec2::new(u * viewport.x, v * viewport.y))
        }
        _ => Err(invalid_params(
            "需要提供逻辑像素 (x, y) 或归一化坐标 (u, v) 二选一",
        )),
    }
}

/// `ash_renderer/pick_at`：按屏幕坐标执行一次场景精确拾取并立即返回命中结果（不碰真实鼠标）。
#[system]
pub(crate) fn pick_at(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: PickAtParams = parse_params(
        params,
        "params 缺失：需要 (x, y) 逻辑像素或 (u, v) 归一化坐标",
    )?;
    let viewport = {
        let mut q = world.query_filtered::<&Window, With<PrimaryWindow>>();
        let window = q
            .single(world)
            .map_err(|_| BrpError::component_error("World 里没有主窗口（PrimaryWindow）"))?;
        Vec2::new(window.width(), window.height())
    };
    if viewport.x <= 0.0 || viewport.y <= 0.0 {
        return Err(BrpError::component_error("主窗口当前最小化或尺寸为零"));
    }
    let screen_pos = resolve_pick_screen_pos(&p, viewport)?;
    let req = ScenePickRequest {
        screen_pos_logical: screen_pos,
        viewport_logical: viewport,
        source: SelectionSource::ViewportPick,
        force_cpu: p.force_cpu,
    };
    let outcome = execute_scene_pick(world, req, p.apply)
        .map_err(BrpError::component_error)?;
    let mut json_val = outcome_to_json(world, &outcome);
    if let Some(obj) = json_val.as_object_mut() {
        obj.insert("applied".to_owned(), json!(p.apply));
    }
    Ok(json_val)
}

/// `ash_renderer/selection_get`：只读查询当前选中实体/光源槽号、点选设置与最近一次拾取报告。
#[system]
pub(crate) fn selection_get(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    Ok(selection_snapshot_json(world))
}

/// `ash_renderer/selection_set` 参数：按实体号（兼容 `"4v1"` 与 `u64` 位）/光源槽号选中、清空选中、更新点选联动设置，或请求相机聚焦。
#[derive(Deserialize, Default)]
struct SelectionSetParams {
    entity: Option<Entity>,
    light_slot: Option<u32>,
    #[serde(default)]
    clear: bool,
    #[serde(default)]
    focus: bool,
    max_click_drag_px: Option<f32>,
    auto_switch_entity_tree: Option<bool>,
}

/// `ash_renderer/selection_set`：修改当前选中对象或点选设置（与 3D 点击和实体树同源）。
#[system]
pub(crate) fn selection_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: SelectionSetParams = match params {
        Some(v) => parse_params(Some(v), "params 格式无效")?,
        None => return Err(invalid_params("至少需要提供一项操作或设置字段")),
    };
    if !p.clear
        && !p.focus
        && p.entity.is_none()
        && p.light_slot.is_none()
        && p.max_click_drag_px.is_none()
        && p.auto_switch_entity_tree.is_none()
    {
        return Err(invalid_params("至少需要提供一项操作或设置字段"));
    }
    if p.clear && (p.entity.is_some() || p.light_slot.is_some()) {
        return Err(invalid_params("clear=true 不得与 entity / light_slot 同时指定"));
    }
    if let Some(px) = p.max_click_drag_px
        && (!px.is_finite() || !CLICK_DRAG_THRESHOLD_RANGE.contains(&px))
    {
        return Err(invalid_params(format!(
            "max_click_drag_px 须在 {:?} 之间",
            CLICK_DRAG_THRESHOLD_RANGE
        )));
    }
    if let Some(entity) = p.entity {
        if world.get_entity(entity).is_err() {
            return Err(BrpError::entity_not_found(entity));
        }
        res_mut::<SelectedEntity>(world)?.select_entity(
            entity,
            p.light_slot,
            SelectionSource::Remote,
        );
    } else if let Some(slot) = p.light_slot {
        if let Some(lighting) = world.get_resource::<LightingGpu>()
            && lighting.clusters().light_record(slot).is_none()
        {
            return Err(invalid_params(format!("局部光源槽 #{slot} 不在场")));
        }
        res_mut::<SelectedEntity>(world)?.select_light_slot(slot, SelectionSource::Remote);
    } else if p.clear {
        res_mut::<SelectedEntity>(world)?.clear(SelectionSource::Remote);
    }
    if p.max_click_drag_px.is_some() || p.auto_switch_entity_tree.is_some() {
        let mut settings = res_mut::<PickClickSettings>(world)?;
        if let Some(px) = p.max_click_drag_px {
            settings.max_click_drag_px = px;
        }
        if let Some(auto) = p.auto_switch_entity_tree {
            settings.auto_switch_entity_tree = auto;
        }
        settings.clamp_all();
    }
    let focused = if p.focus {
        focus_camera_on_selection(world)
    } else {
        false
    };
    // 确认资源存在
    let _ = res::<SelectedEntity>(world)?;
    let mut out = selection_snapshot_json(world);
    if p.focus
        && let Some(obj) = out.as_object_mut()
    {
        obj.insert("focused".to_owned(), json!(focused));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_pick_screen_pos_validates_logical_and_uv() {
        let vp = Vec2::new(1600.0, 900.0);
        let p_xy = PickAtParams {
            x: Some(400.0),
            y: Some(225.0),
            u: None,
            v: None,
            apply: true,
            force_cpu: false,
        };
        assert_eq!(resolve_pick_screen_pos(&p_xy, vp).unwrap(), Vec2::new(400.0, 225.0));

        let p_uv = PickAtParams {
            x: None,
            y: None,
            u: Some(0.5),
            v: Some(0.25),
            apply: true,
            force_cpu: false,
        };
        assert_eq!(resolve_pick_screen_pos(&p_uv, vp).unwrap(), Vec2::new(800.0, 225.0));

        let p_oob = PickAtParams {
            x: Some(1700.0),
            y: Some(100.0),
            u: None,
            v: None,
            apply: true,
            force_cpu: false,
        };
        assert!(resolve_pick_screen_pos(&p_oob, vp).is_err());

        let p_mixed = PickAtParams {
            x: Some(10.0),
            y: Some(10.0),
            u: Some(0.5),
            v: Some(0.5),
            apply: true,
            force_cpu: false,
        };
        assert!(resolve_pick_screen_pos(&p_mixed, vp).is_err());
    }
}
