//! 选中实体的属性快照数据结构与独占采集系统（仅在实体树页激活时由 `run_if` 门控运行）。

use std::any::TypeId;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bevy::{
    asset::{AssetId, UntypedAssetId},
    ecs::{
        reflect::{AppTypeRegistry, ReflectComponent},
        world::EntityRef,
    },
    math::EulerRot,
    pbr::{MeshMaterial3d, StandardMaterial},
    prelude::*,
    reflect::{PartialReflect, ReflectRef},
};

use ash_macros::system;

use super::thumbnails::{
    make_thumbnail, resolve_cached_thumbnail, TexturePreviewHandles, TextureThumb,
    TextureThumbnails,
};
use crate::scene::SelectedEntity;

/// 选中实体属性快照：采集系统在实体树页激活时对选中实体产一份纯数据，属性区只渲染快照。
#[derive(Resource, Default)]
pub(in crate::overlay) struct SelectedDetails {
    pub(super) entity: Option<Entity>,
    pub(super) exists: bool,
    pub(super) name: Option<String>,
    pub(super) children: Option<usize>,
    pub(super) mesh_name: Option<String>,
    pub(super) material_name: Option<String>,
    pub(super) textures: Vec<TextureSlotRow>,
    pub(super) local: Option<TransformVals>,
    pub(super) global_translation: Option<Vec3>,
    pub(super) component_rows: Vec<ComponentRow>,
}

/// 贴图槽快照行。
pub(super) struct TextureSlotRow {
    pub(super) label: &'static str,
    pub(super) id: AssetId<Image>,
    pub(super) name: Option<String>,
    pub(super) thumb: Option<Arc<TextureThumb>>,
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

/// 属性快照采集：独占 `&mut World` 直接写资源，仅在实体树页可见且激活时运行。
#[system]
pub(in crate::overlay) fn collect_selected_details(world: &mut World) {
    let Some(entity) = world.resource::<SelectedEntity>().entity() else {
        world.insert_resource(SelectedDetails::default());
        return;
    };
    let mut details = SelectedDetails {
        entity: Some(entity),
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
    let texture_ids: Vec<(&'static str, AssetId<Image>)> = material_id
        .and_then(|id| {
            world
                .get_resource::<Assets<StandardMaterial>>()
                .and_then(|assets| assets.get(id))
        })
        .map(|mat| {
            TEXTURE_SLOTS
                .iter()
                .filter_map(|(label, get)| get(mat).as_ref().map(|h| (*label, h.id())))
                .collect()
        })
        .unwrap_or_default();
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
    details.mesh_name = mesh_id.and_then(|id| asset_display_name(world, id));
    details.material_name = material_id.and_then(|id| asset_display_name(world, id));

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
    details.textures = texture_ids
        .into_iter()
        .map(|(label, id)| TextureSlotRow {
            label,
            id,
            name: asset_display_name(world, id),
            thumb: thumbs.get(&id).cloned().flatten(),
        })
        .collect();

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
