//! 按需 64×64 PNG 贴图缩略图 BRP 接口：`ash_renderer/texture_thumbnail`。
//!
//! 接收 `asset_id`（与 `entity_details` / `selection_get` 返回的 `asset_id` 字符串同口径），
//! 或接收 `entity` + `slot`（`base_color`/`emissive`/`metallic_roughness`/`normal`/`occlusion`），
//! 复用 `ash_scene::TextureThumbnailCache` 懒降采样并保留不支持格式的负缓存。

use std::fmt::Write as _;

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

type TextureSlotGetter = fn(&AshMaterial) -> &Option<Handle<Image>>;

/// 校验并解析材质五槽名，避免拼写错误被静默吞成无贴图。
fn parse_texture_slot(raw: &str) -> Option<TextureSlotGetter> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "base_color" => Some(|m| &m.base_color_texture),
        "emissive" => Some(|m| &m.emissive_texture),
        "metallic_roughness" => Some(|m| &m.metallic_roughness_texture),
        "normal" => Some(|m| &m.normal_map_texture),
        "occlusion" => Some(|m| &m.occlusion_texture),
        _ => None,
    }
}

fn find_asset_id_by_entity_slot(
    world: &World,
    entity: Entity,
    getter: TextureSlotGetter,
) -> Option<AssetId<Image>> {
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
    getter(mat).as_ref().map(Handle::id)
}

/// 栈上定长格式化缓冲，用于零堆分配比对 `AssetId<Image>` 的 `Display` 字符串。
struct StackFmtBuf {
    buf: [u8; 64],
    len: usize,
}

impl StackFmtBuf {
    fn new() -> Self {
        Self {
            buf: [0; 64],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl std::fmt::Write for StackFmtBuf {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let bytes = s.as_bytes();
        if self.len + bytes.len() > self.buf.len() {
            return Err(std::fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}

fn find_asset_id_by_str(world: &World, trimmed: &str) -> Option<AssetId<Image>> {
    let assets = world.get_resource::<Assets<Image>>()?;
    let mut stack = StackFmtBuf::new();
    assets.ids().find(|id| {
        stack.len = 0;
        if write!(stack, "{id}").is_ok() {
            stack.as_str() == trimmed
        } else {
            id.to_string() == trimmed
        }
    })
}

/// `ash_renderer/texture_thumbnail`：按 `asset_id` 或 `(entity, slot)` 按需返回 64×64 PNG Base64 缩略图。
#[system]
pub(crate) fn texture_thumbnail(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: TextureThumbnailParams =
        parse_params(params, "params 缺失：需要 asset_id 或 (entity + slot)")?;
    let target_id = if let Some(ref raw_id) = p.asset_id {
        let trimmed = raw_id.trim();
        if trimmed.is_empty() {
            return Err(invalid_params("asset_id 不能为空白字符串"));
        }
        find_asset_id_by_str(world, trimmed)
    } else if let (Some(entity), Some(slot)) = (p.entity, &p.slot) {
        let getter = parse_texture_slot(slot).ok_or_else(|| {
            invalid_params(format!(
                "未知 slot: {slot}（支持 base_color/emissive/metallic_roughness/normal/occlusion）"
            ))
        })?;
        find_asset_id_by_entity_slot(world, entity, getter)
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

    world.init_resource::<TextureThumbnailCache>();
    let outcome = world.resource_scope::<TextureThumbnailCache, _>(|world, mut cache| {
        cache.resolve(id, world.get_resource::<Assets<Image>>())
    });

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

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn rejects_blank_asset_id_and_unknown_slot() {
        let mut world = World::new();
        let blank_err = world
            .run_system_once_with(texture_thumbnail, Some(json!({ "asset_id": "   " })))
            .expect("system run");
        assert!(blank_err.is_err());

        let e = world.spawn_empty().id();
        let slot_err = world
            .run_system_once_with(
                texture_thumbnail,
                Some(json!({ "entity": e, "slot": "albedo" })),
            )
            .expect("system run");
        assert!(slot_err.is_err());
    }
}
