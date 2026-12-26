//! 实体与局部光源属性检视 BRP 接口：`ash_renderer/entity_details`。
//!
//! 返回基础名称/子节点与子树可绘计数、本地 YXZ 欧拉与世界坐标、材质摘要卡、
//! 光源卡（方向光/点光/聚光/局部灯槽）、贴图槽位（带稳定 `asset_id` 供
//! `texture_thumbnail` 按需懒取）、三段 GPU 渲染资源与已注册 Reflect 组件字段。

use std::any::TypeId;
use std::collections::HashSet;

use bevy::{
    ecs::{
        reflect::{AppTypeRegistry, ReflectComponent},
        world::EntityRef,
    },
    light::{DirectionalLight, PointLight, SpotLight},
    material::AlphaMode,
    math::{ops, EulerRot},
    prelude::*,
    reflect::{PartialReflect, ReflectRef},
};
use bevy_remote::BrpResult;
use serde::Deserialize;
use serde_json::{json, Value};

use ash_macros::system;

use ash_common::material::{AshMaterial, AshMeshMaterial};
use ash_render_base::LightingGpu;
use ash_render_core::{LIGHT_FLAG_SHADOW, LIGHT_TYPE_SPOT};
use ash_scene::{InstanceLedger, SelectedEntity, TREE_MAX_DEPTH};

use crate::{
    common::params::parse_params_or_default,
    edit::selection::{
        asset_display_name, collect_material_texture_rows, entity_gpu_resources_json_with_textures,
    },
};

/// 单条 Reflect 字段 Debug 文本的最大字符数，避免大集合组件撑爆单次 JSON 响应。
const MAX_REFLECT_FIELD_CHARS: usize = 512;

const SKIP_REFLECT: &[TypeId] = &[
    TypeId::of::<Transform>(),
    TypeId::of::<GlobalTransform>(),
    TypeId::of::<Name>(),
    TypeId::of::<Mesh3d>(),
    TypeId::of::<AshMeshMaterial>(),
    TypeId::of::<Children>(),
    TypeId::of::<ChildOf>(),
];

#[derive(Deserialize, Default)]
struct EntityDetailsParams {
    #[serde(default)]
    entity: Option<Entity>,
    #[serde(default)]
    light_slot: Option<u32>,
}

fn count_subtree_renderables(world: &World, root: Entity) -> usize {
    let Some(ledger) = world.get_resource::<InstanceLedger>() else {
        return 0;
    };
    let mut stack = vec![(root, 0usize)];
    let mut seen = HashSet::new();
    let mut count = 0usize;
    while let Some((e, depth)) = stack.pop() {
        if depth > TREE_MAX_DEPTH || !seen.insert(e) {
            continue;
        }
        if ledger.row(e).is_some() {
            count += 1;
        }
        if let Ok(er) = world.get_entity(e)
            && let Some(children) = er.get::<Children>()
        {
            for child in children.iter() {
                stack.push((child, depth + 1));
            }
        }
    }
    count
}

fn material_card_json(mat: &AshMaterial) -> Value {
    let srgba = mat.base_color.to_srgba();
    let (alpha_mode, alpha_mode_label, alpha_cutoff) = match mat.alpha_mode {
        AlphaMode::Opaque => ("opaque", "不透明 (Opaque)", None),
        AlphaMode::Mask(c) => ("mask", "镂空裁切 (Mask)", Some(c)),
        AlphaMode::Blend => ("blend", "半透明混合 (Blend)", None),
        AlphaMode::Premultiplied => ("premultiplied", "预乘混合 (Premultiplied)", None),
        AlphaMode::Add => ("add", "加法混合 (Add)", None),
        AlphaMode::Multiply => ("multiply", "乘法混合 (Multiply)", None),
        AlphaMode::AlphaToCoverage => ("alpha_to_coverage", "AlphaToCoverage", None),
    };
    json!({
        "base_color_srgb": [srgba.red, srgba.green, srgba.blue, srgba.alpha],
        "metallic": mat.metallic,
        "roughness": mat.perceptual_roughness,
        "reflectance": mat.reflectance,
        "emissive_rgb": [mat.emissive.red, mat.emissive.green, mat.emissive.blue],
        "has_emissive_tex": mat.emissive_texture.is_some(),
        "alpha_mode": alpha_mode,
        "alpha_mode_label": alpha_mode_label,
        "alpha_cutoff": alpha_cutoff,
        "double_sided": mat.double_sided,
    })
}

fn entity_light_card_json(er: &EntityRef, light_slot: Option<u32>) -> Option<Value> {
    let pos = er
        .get::<GlobalTransform>()
        .map(|g| g.translation().to_array());
    if let Some(dir) = er.get::<DirectionalLight>() {
        let srgb = dir.color.to_srgba();
        return Some(json!({
            "kind": "directional",
            "kind_label": "方向光 (Directional)",
            "color_srgb": [srgb.red, srgb.green, srgb.blue],
            "strength_label": "照度",
            "strength_value": dir.illuminance,
            "range": Value::Null,
            "shadows_enabled": dir.shadow_maps_enabled,
            "cone_deg": Value::Null,
            "world_pos": pos,
            "light_slot": light_slot,
        }));
    }
    if let Some(pt) = er.get::<PointLight>() {
        let srgb = pt.color.to_srgba();
        return Some(json!({
            "kind": "point",
            "kind_label": "点光源 (Point)",
            "color_srgb": [srgb.red, srgb.green, srgb.blue],
            "strength_label": "光通量 (lm)",
            "strength_value": pt.intensity,
            "range": pt.range,
            "shadows_enabled": pt.shadow_maps_enabled,
            "cone_deg": Value::Null,
            "world_pos": pos,
            "light_slot": light_slot,
        }));
    }
    if let Some(sp) = er.get::<SpotLight>() {
        let srgb = sp.color.to_srgba();
        return Some(json!({
            "kind": "spot",
            "kind_label": "聚光灯 (Spot)",
            "color_srgb": [srgb.red, srgb.green, srgb.blue],
            "strength_label": "光通量 (lm)",
            "strength_value": sp.intensity,
            "range": sp.range,
            "shadows_enabled": sp.shadow_maps_enabled,
            "cone_deg": [sp.inner_angle.to_degrees(), sp.outer_angle.to_degrees()],
            "world_pos": pos,
            "light_slot": light_slot,
        }));
    }
    None
}

fn light_slot_card_json(world: &World, slot: u32) -> Option<Value> {
    let record = world
        .get_resource::<LightingGpu>()?
        .clusters()
        .light_record(slot)?;
    let is_spot = record.light_type() == LIGHT_TYPE_SPOT;
    let cone_deg = is_spot.then(|| {
        let inner = ops::acos(record.cos_inner.clamp(-1.0, 1.0)).to_degrees();
        let outer = ops::acos(record.cos_outer.clamp(-1.0, 1.0)).to_degrees();
        [inner, outer]
    });
    let srgb = Color::linear_rgb(
        record.color_intensity[0].clamp(0.0, 1.0),
        record.color_intensity[1].clamp(0.0, 1.0),
        record.color_intensity[2].clamp(0.0, 1.0),
    )
    .to_srgba();
    Some(json!({
        "kind": if is_spot { "brp_spot" } else { "brp_point" },
        "kind_label": if is_spot { "局部聚光灯 (BRP 槽)" } else { "局部点光源 (BRP 槽)" },
        "color_srgb": [srgb.red, srgb.green, srgb.blue],
        "strength_label": "强度",
        "strength_value": record.color_intensity[3],
        "range": record.pos_radius[3],
        "shadows_enabled": (record.flags & LIGHT_FLAG_SHADOW) != 0,
        "cone_deg": cone_deg,
        "world_pos": [record.pos_radius[0], record.pos_radius[1], record.pos_radius[2]],
        "light_slot": slot,
    }))
}

fn truncate_debug(mut text: String, max_chars: usize) -> String {
    if let Some((byte_idx, _)) = text.char_indices().nth(max_chars) {
        text.truncate(byte_idx);
        text.push('…');
    }
    text
}

fn reflect_field_rows(v: &dyn PartialReflect) -> Vec<Value> {
    match v.reflect_ref() {
        ReflectRef::Struct(s) => (0..s.field_len())
            .filter_map(|i| {
                let field = s.field_at(i)?;
                Some(json!([
                    s.name_at(i)?,
                    truncate_debug(format!("{field:?}"), MAX_REFLECT_FIELD_CHARS)
                ]))
            })
            .collect(),
        _ => vec![json!([
            "值",
            truncate_debug(format!("{v:?}"), MAX_REFLECT_FIELD_CHARS)
        ])],
    }
}

fn component_rows_json(world: &World, er: &EntityRef) -> Vec<Value> {
    let components = world.components();
    let registry = world.get_resource::<AppTypeRegistry>().map(|r| r.read());
    let reflected_fields = |tid: TypeId| -> Option<Vec<Value>> {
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
        .map(|info| {
            json!({
                "name": info.name().shortname().to_string(),
                "fields": info.type_id().and_then(&reflected_fields),
            })
        })
        .collect()
}

/// 组装指定实体或局部灯槽的完整属性快照（只读）。
pub(crate) fn collect_entity_details_json(
    world: &World,
    entity_opt: Option<Entity>,
    light_slot_opt: Option<u32>,
) -> Value {
    let Some(entity) = entity_opt else {
        if let Some(slot) = light_slot_opt {
            let light_card = light_slot_card_json(world, slot);
            return json!({
                "entity": Value::Null,
                "entity_bits": Value::Null,
                "light_slot": slot,
                "exists": light_card.is_some(),
                "name": format!("局部光源 槽 #{slot}"),
                "children_count": Value::Null,
                "subtree_renderable_count": 0,
                "mesh_name": Value::Null,
                "material_name": Value::Null,
                "local": Value::Null,
                "global_translation": Value::Null,
                "material_card": Value::Null,
                "light_card": light_card,
                "textures": [],
                "gpu_resources": Value::Null,
                "components": [],
            });
        }
        return json!({
            "entity": Value::Null,
            "entity_bits": Value::Null,
            "light_slot": Value::Null,
            "exists": false,
        });
    };

    let Ok(er) = world.get_entity(entity) else {
        return json!({
            "entity": entity.to_string(),
            "entity_bits": entity.to_bits(),
            "light_slot": light_slot_opt,
            "exists": false,
        });
    };

    let name = er.get::<Name>().map(|n| n.as_str().to_owned());
    let children_count = er.get::<Children>().map(Children::len);
    let subtree_renderable_count = if children_count.is_some() {
        count_subtree_renderables(world, entity)
    } else {
        0
    };
    let local = er.get::<Transform>().map(|t| {
        let (yaw, pitch, roll) = t.rotation.to_euler(EulerRot::YXZ);
        json!({
            "translation": t.translation.to_array(),
            "rotation_euler_deg": [yaw.to_degrees(), pitch.to_degrees(), roll.to_degrees()],
            "scale": t.scale.to_array(),
        })
    });
    let global_translation = er
        .get::<GlobalTransform>()
        .map(|g| g.translation().to_array());

    let ledger_row = world
        .get_resource::<InstanceLedger>()
        .and_then(|l| l.row(entity));
    let effective_mesh_id = ledger_row
        .map(|r| r.mesh.id())
        .or_else(|| er.get::<Mesh3d>().map(|m| m.0.id()));
    let effective_mat_id = ledger_row
        .map(|r| r.material.id())
        .or_else(|| er.get::<AshMeshMaterial>().map(|m| m.0.id()));
    let mesh_name = effective_mesh_id.and_then(|id| asset_display_name(world, id));
    let material_name = effective_mat_id.and_then(|id| asset_display_name(world, id));

    let mat_ref = effective_mat_id.and_then(|id| {
        world
            .get_resource::<Assets<AshMaterial>>()
            .and_then(|assets| assets.get(id))
    });
    let material_card = mat_ref.map(material_card_json);
    let tex_scan = mat_ref.map(|m| collect_material_texture_rows(world, m));
    let textures: Vec<Value> = tex_scan
        .as_ref()
        .map(|(rows, _)| rows.iter().map(|r| r.to_json(Some(world))).collect())
        .unwrap_or_default();
    let light_card = entity_light_card_json(&er, light_slot_opt)
        .or_else(|| light_slot_opt.and_then(|s| light_slot_card_json(world, s)));
    let gpu_resources = entity_gpu_resources_json_with_textures(
        world,
        entity,
        tex_scan.as_ref().map(|(rows, bytes)| (rows.as_slice(), *bytes)),
    );
    let components = component_rows_json(world, &er);

    json!({
        "entity": entity.to_string(),
        "entity_bits": entity.to_bits(),
        "light_slot": light_slot_opt,
        "exists": true,
        "name": name,
        "children_count": children_count,
        "subtree_renderable_count": subtree_renderable_count,
        "mesh_name": mesh_name,
        "material_name": material_name,
        "local": local,
        "global_translation": global_translation,
        "material_card": material_card,
        "light_card": light_card,
        "textures": textures,
        "gpu_resources": gpu_resources,
        "components": components,
    })
}

/// `ash_renderer/entity_details`：只读查询指定实体（或默认当前选中对象）的完整属性快照。
#[system]
pub(crate) fn entity_details(In(params): In<Option<Value>>, world: &World) -> BrpResult {
    let p: EntityDetailsParams = parse_params_or_default(params)?;
    let (entity_opt, light_slot_opt) = if p.entity.is_some() || p.light_slot.is_some() {
        (p.entity, p.light_slot)
    } else if let Some(sel) = world.get_resource::<SelectedEntity>() {
        (sel.entity(), sel.light_slot())
    } else {
        (None, None)
    };
    Ok(collect_entity_details_json(world, entity_opt, light_slot_opt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_entity_transform_light_and_components() {
        let mut world = World::new();
        let e = world
            .spawn((
                Name::new("WarmLamp"),
                Transform::from_xyz(1.0, 2.0, 3.0),
                GlobalTransform::from_xyz(1.0, 2.0, 3.0),
                PointLight {
                    intensity: 450.0,
                    range: 12.0,
                    ..Default::default()
                },
            ))
            .id();

        let snap = collect_entity_details_json(&world, Some(e), None);
        assert_eq!(snap["exists"], true);
        assert_eq!(snap["name"], "WarmLamp");
        assert_eq!(snap["local"]["translation"], json!([1.0, 2.0, 3.0]));
        assert_eq!(snap["light_card"]["kind"], "point");
        assert_eq!(snap["light_card"]["strength_value"], 450.0);
        assert_eq!(snap["light_card"]["range"], 12.0);
    }

    #[test]
    fn handles_missing_entity_gracefully() {
        let mut world = World::new();
        let e = world.spawn_empty().id();
        world.despawn(e);
        let snap = collect_entity_details_json(&world, Some(e), None);
        assert_eq!(snap["exists"], false);
    }
}
