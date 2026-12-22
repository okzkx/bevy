//! 按需 64×64 PNG 贴图缩略图 BRP 接口：`ash_renderer/texture_thumbnail`。
//!
//! 接收 `asset_id`（与 `entity_details` / `selection_get` 返回的 `asset_id` 字符串同口径），
//! 或接收 `entity` + `slot`（`base_color`/`emissive`/`metallic_roughness`/`normal`/`occlusion`），
//! 复用 `ash_scene::TextureThumbnailCache` 懒降采样并保留 BCn 负缓存，绝不重复解码。

use bevy::{asset::AssetId, prelude::*};
use bevy_remote::BrpResult;
use serde::Deserialize;
use serde_json::{json, Value};

use ash_macros::system;

use ash_common::material::{AshMaterial, AshMeshMaterial};
use ash_scene::{InstanceLedger, TextureThumbOutcome, TextureThumbnailCache};

use crate::common::params::{invalid_params, parse_params};

#[derive(Deserialize, Default)]
struct TextureThumbnailParams {
    #[serde(default)]
    asset_id: Option<String>,
    #[serde(default)]
    entity: Option<Entity>,
    #[serde(default)]
    slot: Option<String>,
}

fn find_asset_id_by_entity_slot(world: &World, entity: Entity, slot: &str) -> Option<AssetId<Image>> {
    let mat_id = world
        .get_resource::<InstanceLedger>()
        .and_then(|l| l.row(entity))
        .map(|r| r.material.id())
        .or_else(|| {
            world
                .get_entity(entity)
                .ok()
                .and_then(|er| er.get::<AshMeshMaterial>().map(|m| m.0.id()))
        })?;
    let mat = world
        .get_resource::<Assets<AshMaterial>>()
        .and_then(|assets| assets.get(mat_id))?;
    let handle = match slot.trim().to_ascii_lowercase().as_str() {
        "base_color" => mat.base_color_texture.as_ref(),
        "emissive" => mat.emissive_texture.as_ref(),
        "metallic_roughness" => mat.metallic_roughness_texture.as_ref(),
        "normal" => mat.normal_map_texture.as_ref(),
        "occlusion" => mat.occlusion_texture.as_ref(),
        _ => None,
    }?;
    Some(handle.id())
}

fn find_asset_id_by_str(world: &World, needle: &str) -> Option<AssetId<Image>> {
    let trimmed = needle.trim();
    if trimmed.is_empty() {
        return None;
    }
    let assets = world.get_resource::<Assets<Image>>()?;
    assets.ids().find(|id| id.to_string() == trimmed)
}

/// `ash_renderer/texture_thumbnail`：按 `asset_id` 或 `(entity, slot)` 按需返回 64×64 PNG Base64 缩略图。
#[system]
pub(crate) fn texture_thumbnail(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: TextureThumbnailParams = parse_params(
        params,
        "params 缺失：需要 asset_id 或 (entity + slot)",
    )?;
    let target_id = if let Some(ref raw_id) = p.asset_id {
        find_asset_id_by_str(world, raw_id)
    } else if let (Some(entity), Some(slot)) = (p.entity, &p.slot) {
        find_asset_id_by_entity_slot(world, entity, slot)
    } else {
        return Err(invalid_params("需要提供 asset_id，或同时提供 entity 与 slot"));
    };

    let Some(id) = target_id else {
        return Ok(json!({
            "asset_id": p.asset_id,
            "available": false,
            "reason": "未找到对应的 Image 资产或材质槽位无贴图",
            "format": Value::Null,
        }));
    };

    if !world.contains_resource::<TextureThumbnailCache>() {
        world.insert_resource(TextureThumbnailCache::default());
    }
    let mut cache = world.remove_resource::<TextureThumbnailCache>().unwrap_or_default();
    let outcome = cache.resolve(id, world.get_resource::<Assets<Image>>());
    world.insert_resource(cache);

    match outcome {
        TextureThumbOutcome::Available(data) => Ok(json!({
            "asset_id": id.to_string(),
            "available": true,
            "width": data.width,
            "height": data.height,
            "mime": "image/png",
            "png_base64": data.png_base64,
            "format": data.format_label,
        })),
        TextureThumbOutcome::Unavailable {
            reason,
            format_label,
        } => Ok(json!({
            "asset_id": id.to_string(),
            "available": false,
            "reason": reason,
            "format": format_label,
        })),
    }
}
