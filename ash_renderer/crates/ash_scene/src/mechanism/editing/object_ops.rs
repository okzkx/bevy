//! 对象写操作，为 BRP 与其他写入方提供共享实现。
//! 本模块不维护账本；组件变化由 Changed/Removed 通道发现。
//! despawn 和摘组件由 Bevy 的 World 操作处理。

use bevy::{
    asset::{AssetPath, AssetServer},
    prelude::*,
};

use ash_common::material::{AshMaterial, AshMeshMaterial};

use super::scene_op_error::ObjectOpError;
use super::scene_tree_cache::SceneTreeCache;
use super::texture_thumbnail::TextureThumbnailCache;
use super::unload_world_summary::UnloadWorldSummary;
use crate::mechanism::{
    GltfStreamManager, ImageMipDemand, LastScenePick, ManagedSceneRoot, PendingScenePick,
    SceneResetEpoch, SelectedEntity, SelectionSource, StreamingLoadProgress,
};

#[derive(Debug, Default)]
pub struct HandleSwapReadback {
    pub mesh: Option<AssetId<Mesh>>,
    pub material: Option<AssetId<AshMaterial>>,
}

/// 加载中句柄的资产 ID；加载完成前后保持不变。
#[derive(Debug)]
pub struct LoadedMeshReadback {
    pub entity: Entity,
    pub mesh: AssetId<Mesh>,
}

/// 先用 `try_parse` 校验动态路径，避免非法输入在转换时 panic；失败作为操作错误返回。
fn parse_asset_path(path: &str) -> Result<AssetPath<'static>, ObjectOpError> {
    AssetPath::try_parse(path)
        .map(AssetPath::into_owned)
        .map_err(|e| ObjectOpError::InvalidAssetPath(format!("{path}: {e}")))
}

/// 目标实体须在 World。
fn ensure_entity(world: &World, entity: Entity) -> Result<(), ObjectOpError> {
    world
        .get_entity(entity)
        .map(|_| ())
        .map_err(|_| ObjectOpError::EntityMissing(entity))
}

/// 克隆源的三件套（mesh/材质柄 + Transform），供克隆与批量生成共用。
///
/// # Errors
/// 源缺 Mesh3d/MeshMaterial3d（`SourceNotPrimitive`）或缺 Transform。
pub fn primitive_parts(
    world: &World,
    source: Entity,
) -> Result<(Mesh3d, AshMeshMaterial, Transform), ObjectOpError> {
    let mesh = world
        .get::<Mesh3d>(source)
        .cloned()
        .ok_or(ObjectOpError::SourceNotPrimitive(source))?;
    let material = world
        .get::<AshMeshMaterial>(source)
        .cloned()
        .ok_or(ObjectOpError::SourceNotPrimitive(source))?;
    let transform = world
        .get::<Transform>(source)
        .copied()
        .ok_or(ObjectOpError::ComponentMissing("Transform", source))?;
    Ok((mesh, material, transform))
}

/// 复制源实体的 mesh/material 句柄和 Transform，并按 offset 平移；新实体与源共享资产。
///
/// # Errors
/// 源实体缺席或缺 Mesh3d/MeshMaterial3d/Transform。
pub fn spawn_primitive_clone(
    world: &mut World,
    source: Entity,
    offset: Vec3,
    name_suffix: &str,
) -> Result<Entity, ObjectOpError> {
    if !offset.is_finite() {
        return Err(ObjectOpError::InvalidParams("offset 必须为有限三维向量".into()));
    }
    let (mesh, material, mut transform) = primitive_parts(world, source)?;
    transform.translation += offset;
    let name = world
        .get::<Name>(source)
        .map(|n| Name::new(format!("{}{name_suffix}", n.as_str())));
    let mut spawned = world.spawn((mesh, material, transform));
    if let Some(name) = name {
        spawned.insert(name);
    }
    Ok(spawned.id())
}

/// 将源实体的 mesh/material 句柄原子写入目标；目标与源共享资产。至少提供一个来源实体。
/// 先全量预校验所有源与目标组件，任一缺失则零写入返回错误。
///
/// # Errors
/// 目标/源实体缺席、源非 primitive、目标缺对应组件。
pub fn replace_handles(
    world: &mut World,
    target: Entity,
    mesh_from: Option<Entity>,
    material_from: Option<Entity>,
) -> Result<HandleSwapReadback, ObjectOpError> {
    ensure_entity(world, target)?;
    if mesh_from.is_none() && material_from.is_none() {
        return Err(ObjectOpError::NothingToDo);
    }
    let next_mesh = match mesh_from {
        None => None,
        Some(source) => {
            let handle = world
                .get::<Mesh3d>(source)
                .map(|m| m.0.clone())
                .ok_or(ObjectOpError::SourceNotPrimitive(source))?;
            if world.get::<Mesh3d>(target).is_none() {
                return Err(ObjectOpError::ComponentMissing("Mesh3d", target));
            }
            Some(handle)
        }
    };
    let next_material = match material_from {
        None => None,
        Some(source) => {
            let handle = world
                .get::<AshMeshMaterial>(source)
                .map(|m| m.0.clone())
                .ok_or(ObjectOpError::SourceNotPrimitive(source))?;
            if world.get::<AshMeshMaterial>(target).is_none() {
                return Err(ObjectOpError::ComponentMissing("AshMeshMaterial", target));
            }
            Some(handle)
        }
    };
    let mut readback = HandleSwapReadback::default();
    if let Some(handle) = next_mesh {
        let mut slot = world
            .get_mut::<Mesh3d>(target)
            .ok_or(ObjectOpError::ComponentMissing("Mesh3d", target))?;
        readback.mesh = Some(handle.id());
        slot.0 = handle;
    }
    if let Some(handle) = next_material {
        let mut slot = world
            .get_mut::<AshMeshMaterial>(target)
            .ok_or(ObjectOpError::ComponentMissing("AshMeshMaterial", target))?;
        readback.material = Some(handle.id());
        slot.0 = handle;
    }
    Ok(readback)
}

/// 发起异步加载并把加载中句柄写进 `entity` 的 `Mesh3d`（先校验组件与 `AssetServer` 资源）。
fn bind_loaded_mesh(
    world: &mut World,
    entity: Entity,
    path: AssetPath<'static>,
) -> Result<LoadedMeshReadback, ObjectOpError> {
    if world.get::<Mesh3d>(entity).is_none() {
        return Err(ObjectOpError::ComponentMissing("Mesh3d", entity));
    }
    let handle: Handle<Mesh> = world
        .get_resource::<AssetServer>()
        .ok_or(ObjectOpError::ResourceMissing("AssetServer"))?
        .load(path);
    let mut slot = world
        .get_mut::<Mesh3d>(entity)
        .ok_or(ObjectOpError::ComponentMissing("Mesh3d", entity))?;
    let mesh = handle.id();
    slot.0 = handle;
    Ok(LoadedMeshReadback { entity, mesh })
}

/// 异步加载 mesh 并换绑到既有实体；立即写入加载中句柄，路径先经 [`parse_asset_path`] 校验。
///
/// # Errors
/// 目标实体缺席、路径非法、缺 `Mesh3d` 或缺 `AssetServer`。
pub fn load_mesh_rebind(
    world: &mut World,
    target: Entity,
    path: &str,
) -> Result<LoadedMeshReadback, ObjectOpError> {
    ensure_entity(world, target)?;
    let path = parse_asset_path(path)?;
    bind_loaded_mesh(world, target, path)
}

/// 异步加载 mesh 并挂到新实体上：克隆 `source` 的结构（材质柄/
/// 变换/Name，语义同 [`spawn_primitive_clone`]），`Mesh3d` 换成加载中柄——
/// 账本立即入行、画面在到货帧出现新对象。失败语义同 [`load_mesh_rebind`]。
///
/// # Errors
/// 源实体缺席、非 primitive、缺 `Transform` 或缺 `AssetServer`。
pub fn spawn_with_loaded_mesh(
    world: &mut World,
    source: Entity,
    path: &str,
    offset: Vec3,
    name_suffix: &str,
) -> Result<LoadedMeshReadback, ObjectOpError> {
    let path = parse_asset_path(path)?;
    if !world.contains_resource::<AssetServer>() {
        return Err(ObjectOpError::ResourceMissing("AssetServer"));
    }
    let entity = spawn_primitive_clone(world, source, offset, name_suffix)?;
    bind_loaded_mesh(world, entity, path)
}

/// 异步加载贴图并写入目标材质的 base_color_texture 槽；资产事件通知读侧。
/// 先校验目标组件、材质资产与 `AssetServer` 资源，再发起加载，避免失败留下无主加载请求。
/// 坑：材质是原位修改，共享该材质的实体都会受影响。
///
/// # Errors
/// 目标实体缺席、路径非法、非 primitive、缺 `MeshMaterial3d`、资源缺席或材质资产不在容器。
pub fn load_image_slot(
    world: &mut World,
    target: Entity,
    path: &str,
) -> Result<AssetId<Image>, ObjectOpError> {
    ensure_entity(world, target)?;
    let material = world
        .get::<AshMeshMaterial>(target)
        .map(|m| m.0.clone())
        .ok_or(ObjectOpError::ComponentMissing("AshMeshMaterial", target))?;
    let path = parse_asset_path(path)?;
    if !world.contains_resource::<AssetServer>() {
        return Err(ObjectOpError::ResourceMissing("AssetServer"));
    }
    let material_exists = world
        .get_resource::<Assets<AshMaterial>>()
        .ok_or(ObjectOpError::ResourceMissing("Assets<AshMaterial>"))?
        .get(&material)
        .is_some();
    if !material_exists {
        return Err(ObjectOpError::MaterialAssetMissing(target));
    }
    let handle = world
        .get_resource::<AssetServer>()
        .ok_or(ObjectOpError::ResourceMissing("AssetServer"))?
        .load(path);
    let mut assets = world
        .get_resource_mut::<Assets<AshMaterial>>()
        .ok_or(ObjectOpError::ResourceMissing("Assets<AshMaterial>"))?;
    let mut asset = assets
        .get_mut(&material)
        .ok_or(ObjectOpError::MaterialAssetMissing(target))?;
    asset.base_color_texture = Some(handle.clone());
    Ok(handle.id())
}

/// 触发指定资产路径的重载：统一先经 [`parse_asset_path`] 预校验，防止非法路径 panic。
///
/// # Errors
/// 路径非法或 `AssetServer` 资源缺席。
pub fn reload_asset_path(world: &World, path: &str) -> Result<(), ObjectOpError> {
    let parsed = parse_asset_path(path)?;
    world
        .get_resource::<AssetServer>()
        .ok_or(ObjectOpError::ResourceMissing("AssetServer"))?
        .reload(parsed);
    Ok(())
}

/// 整场景动态进场（可显式指定 `stream` / `legacy` 模式），返回 `(场景根实体, 实际生效模式)`。
///
/// # Errors
/// 路径非法或缺少必需资源（如 `AssetServer`）。
pub fn load_world_scene_with_mode(
    world: &mut World,
    path: &str,
    mode_override: Option<crate::mechanism::SceneLoaderMode>,
) -> Result<(Entity, &'static str), ObjectOpError> {
    let _parsed = parse_asset_path(path)?;
    let mode = mode_override.unwrap_or_else(|| {
        world
            .get_resource::<crate::mechanism::GltfStreamConfig>()
            .map(|cfg| cfg.default_mode)
            .unwrap_or(crate::mechanism::SceneLoaderMode::Legacy)
    });
    let cam_hint = world
        .query_filtered::<&GlobalTransform, With<Camera>>()
        .iter(world)
        .next()
        .map(GlobalTransform::translation);
    match crate::mechanism::launch_gltf_scene(world, path, mode, cam_hint) {
        Ok(outcome) => Ok((outcome.root_entity, outcome.mode)),
        Err(msg) if msg.contains("AssetServer") => Err(ObjectOpError::ResourceMissing("AssetServer")),
        Err(msg) => Err(ObjectOpError::InvalidAssetPath(msg)),
    }
}

/// 卸载当前世界中所有由启动进场或 `load_world` 创建的受管场景根实体（幂等，空世界安全返回）：
/// 1. 取消流式进场管理器中的全部在飞任务并推进加载代次，拦截后台延迟回包；
/// 2. 递归销毁全部带 [`ManagedSceneRoot`] 标记的场景子树（宿主主相机、主方向光与系统实体完好保留）；
/// 3. 清空当前选中态、待处理点选请求、贴图降级锁定与流式加载进度；
/// 4. 推进 [`SceneResetEpoch`] 通知上传链取消后台 BCn 积压并通知渲染侧复位缓存。
pub fn unload_world_scenes(world: &mut World) -> UnloadWorldSummary {
    let (canceled_stream_tasks, generation) = world
        .get_resource_or_init::<GltfStreamManager>()
        .cancel_all();

    let roots: Vec<Entity> = world
        .query_filtered::<Entity, With<ManagedSceneRoot>>()
        .iter(world)
        .collect();
    let unloaded_roots = roots.len();
    for root in roots {
        if world.get_entity(root).is_ok() {
            world.despawn(root);
        }
    }

    if let Some(mut selected) = world.get_resource_mut::<SelectedEntity>() {
        selected.clear(SelectionSource::Remote);
    }
    if let Some(mut pending_pick) = world.get_resource_mut::<PendingScenePick>() {
        let _ = pending_pick.take();
    }
    if let Some(mut last_pick) = world.get_resource_mut::<LastScenePick>() {
        last_pick.outcome = None;
    }
    if let Some(mut mip_demand) = world.get_resource_mut::<ImageMipDemand>() {
        let _ = mip_demand.clear();
    }
    if let Some(mut progress) = world.get_resource_mut::<StreamingLoadProgress>() {
        *progress = StreamingLoadProgress::default();
    }
    if let Some(mut thumbs) = world.get_resource_mut::<TextureThumbnailCache>() {
        thumbs.clear();
    }
    if let Some(mut tree_cache) = world.get_resource_mut::<SceneTreeCache>() {
        tree_cache.mark_dirty();
    }

    let reset_epoch = world.get_resource_or_init::<SceneResetEpoch>().bump();
    info!(
        "[scene] 已卸载受管场景：销毁根实体 {unloaded_roots} 棵，取消流式任务 {canceled_stream_tasks} 项，加载代次 → {generation}，复位代数 → {reset_epoch}"
    );
    UnloadWorldSummary {
        unloaded_roots,
        canceled_stream_tasks,
        generation,
        reset_epoch,
    }
}

/// 解析场景生成源实体：显式给定则直接返回，缺省取场景中首个可渲染 primitive。
///
/// # Errors
/// 未传 `source` 且场景中不存在带 `Mesh3d` + `MeshMaterial3d<StandardMaterial>` 的实体。
pub fn resolve_primitive_source(
    world: &mut World,
    source: Option<Entity>,
) -> Result<Entity, ObjectOpError> {
    if let Some(entity) = source {
        return Ok(entity);
    }
    world
        .query_filtered::<Entity, (With<Mesh3d>, With<AshMeshMaterial>)>()
        .iter(world)
        .next()
        .ok_or_else(|| ObjectOpError::InvalidParams("场景无可渲染 primitive，source 不能缺省".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_handles_is_atomic_on_second_source_failure() {
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<AshMaterial>>();
        let m1 = world
            .resource_mut::<Assets<Mesh>>()
            .add(Mesh::from(Sphere::new(0.5)));
        let m2 = world
            .resource_mut::<Assets<Mesh>>()
            .add(Mesh::from(Cuboid::new(1.0, 1.0, 1.0)));
        let mat1 = world
            .resource_mut::<Assets<AshMaterial>>()
            .add(AshMaterial::default());

        let target = world.spawn((Mesh3d(m1.clone()), AshMeshMaterial(mat1))).id();
        let src_mesh = world.spawn(Mesh3d(m2)).id();
        let bad_mat_src = world.spawn_empty().id();

        let err = replace_handles(&mut world, target, Some(src_mesh), Some(bad_mat_src));
        assert!(matches!(err, Err(ObjectOpError::SourceNotPrimitive(_))));
        // 目标 Mesh3d 必须保持原值，不可半写入
        assert_eq!(world.get::<Mesh3d>(target).unwrap().0.id(), m1.id());
    }

    #[test]
    fn load_ops_return_error_instead_of_panicking_when_resources_missing() {
        let mut world = World::new();
        let entity = world
            .spawn((
                Mesh3d(Handle::<Mesh>::default()),
                AshMeshMaterial(Handle::<AshMaterial>::default()),
                Transform::IDENTITY,
            ))
            .id();

        assert!(matches!(
            load_mesh_rebind(&mut world, entity, "foo.gltf#Mesh0/Primitive0"),
            Err(ObjectOpError::ResourceMissing("AssetServer"))
        ));
        assert!(matches!(
            load_image_slot(&mut world, entity, "foo.png"),
            Err(ObjectOpError::ResourceMissing("AssetServer"))
        ));
        assert!(matches!(
            reload_asset_path(&world, "foo.png"),
            Err(ObjectOpError::ResourceMissing("AssetServer"))
        ));
        assert!(matches!(
            load_world_scene_with_mode(&mut world, "foo.glb", None),
            Err(ObjectOpError::ResourceMissing("AssetServer"))
        ));
        assert!(matches!(
            reload_asset_path(&world, "bad.gltf#"),
            Err(ObjectOpError::InvalidAssetPath(_))
        ));
        assert_eq!(resolve_primitive_source(&mut world, None).ok(), Some(entity));
    }

    #[test]
    fn unload_world_scenes_is_idempotent_on_empty_world() {
        let mut world = World::new();
        let first = unload_world_scenes(&mut world);
        assert_eq!(first.unloaded_roots, 0);
        assert_eq!(first.canceled_stream_tasks, 0);
        assert_eq!(first.generation, 1);
        assert_eq!(first.reset_epoch, 1);

        let second = unload_world_scenes(&mut world);
        assert_eq!(second.unloaded_roots, 0);
        assert_eq!(second.canceled_stream_tasks, 0);
        assert_eq!(second.generation, 2);
        assert_eq!(second.reset_epoch, 2);
    }

    #[test]
    fn unload_world_scenes_despawns_managed_tree_and_preserves_host_entities() {
        use bevy::{camera::Camera, light::DirectionalLight};
        use crate::mechanism::{ScenePickOutcome, ScenePickRequest};

        let mut world = World::new();
        world.init_resource::<SelectedEntity>();
        world.init_resource::<PendingScenePick>();
        world.init_resource::<LastScenePick>();
        world.init_resource::<ImageMipDemand>();
        world.insert_resource(StreamingLoadProgress {
            active: true,
            scene_path: "scenes/indoor/sponza/glTF/Sponza.gltf".into(),
            loader_mode: "stream",
            total_nodes: 10,
            total_primitives: 20,
            scene_aabb: Some((Vec3::ZERO, Vec3::ONE)),
            ..Default::default()
        });

        let camera = world.spawn((Camera::default(), Transform::IDENTITY)).id();
        let sun = world
            .spawn((DirectionalLight::default(), Transform::IDENTITY))
            .id();

        let root = world
            .spawn((
                Transform::IDENTITY,
                Name::new("Scene0"),
                ManagedSceneRoot::new("scenes/indoor/sponza/glTF/Sponza.gltf"),
            ))
            .id();
        let node = world.spawn((Transform::IDENTITY, ChildOf(root))).id();
        let prim = world
            .spawn((
                Mesh3d(Handle::<Mesh>::default()),
                AshMeshMaterial(Handle::<AshMaterial>::default()),
                Transform::IDENTITY,
                ChildOf(node),
            ))
            .id();

        world
            .resource_mut::<SelectedEntity>()
            .select_entity(prim, None, SelectionSource::ViewportPick);
        world.resource_mut::<PendingScenePick>().set(ScenePickRequest {
            screen_pos_logical: Vec2::new(10.0, 20.0),
            viewport_logical: Vec2::new(100.0, 100.0),
            source: SelectionSource::ViewportPick,
            force_cpu: false,
        });
        world.resource_mut::<LastScenePick>().record(ScenePickOutcome {
            hit: true,
            entity: Some(prim),
            ..Default::default()
        });
        let img_id = Handle::<Image>::default().id();
        world.resource_mut::<ImageMipDemand>().pin_coarse(img_id, 3);

        let summary = unload_world_scenes(&mut world);
        assert_eq!(summary.unloaded_roots, 1);
        assert_eq!(summary.generation, 1);
        assert_eq!(summary.reset_epoch, 1);

        // 受管场景根及整棵子树必须被递归销毁
        assert!(world.get_entity(root).is_err());
        assert!(world.get_entity(node).is_err());
        assert!(world.get_entity(prim).is_err());

        // 宿主主相机与主方向光必须完好保留
        assert!(world.get_entity(camera).is_ok());
        assert!(world.get_entity(sun).is_ok());

        // 选中态、点选队列、贴图降级锁定与流式进度必须复位
        assert!(world.resource::<SelectedEntity>().is_empty());
        assert!(world.resource::<PendingScenePick>().peek().is_none());
        assert!(world.resource::<LastScenePick>().outcome.is_none());
        assert_eq!(world.resource::<ImageMipDemand>().pinned_count(), 0);
        let prog = world.resource::<StreamingLoadProgress>();
        assert!(!prog.active);
        assert!(prog.scene_path.is_empty());
        assert!(prog.scene_aabb.is_none());
    }
}
