//! glTF JSON 头部骨架展开器：不触碰数百 MB BIN 主体，首帧立刻生成完整节点层级、
//! `StandardMaterial`、预占位 `Handle<Mesh>` / `Handle<Image>` 与保守世界包围盒。

use std::collections::{HashMap, HashSet};
use std::path::Path;

use bevy::{
    asset::AssetId,
    gltf::gltf,
    image::{ImageAddressMode, ImageFilterMode, ImageSamplerDescriptor},
    material::AlphaMode,
    prelude::*,
};

use ash_common::material::{AshMaterial, AshMeshMaterial};
use ash_render_core::instance_abi::conservative_world_aabb;

use crate::mechanism::editing::TREE_MAX_DEPTH;

use super::{
    gltf_header::{percent_decode_uri, BufferSource, ParsedGltfHeader},
    gltf_image_reader::{ImageDataSource, ImageTask},
    gltf_mesh_reader::{extract_primitive_task, PrimitiveTask},
    managed_scene_root::ManagedSceneRoot,
};

/// 贴图去重键：`(glTF 图像索引, 是否 sRGB, 采样器索引)`。
type ImageDedupKey = (usize, bool, Option<usize>);
type ImageDedupMap = HashMap<ImageDedupKey, (Handle<Image>, ImageTask)>;

/// 首帧骨架展开产物：根实体、包围盒、待投递网格/贴图任务及其空间中心列表。
pub(super) struct BuiltSkeleton {
    pub(super) root_entity: Entity,
    pub(super) total_nodes: usize,
    pub(super) total_primitives: usize,
    pub(super) scene_aabb: Option<(Vec3, Vec3)>,
    pub(super) prim_tasks: HashMap<AssetId<Mesh>, (Handle<Mesh>, PrimitiveTask)>,
    pub(super) image_tasks: HashMap<AssetId<Image>, (Handle<Image>, ImageTask)>,
    pub(super) mesh_centers: HashMap<AssetId<Mesh>, Vec<Vec3>>,
    pub(super) image_centers: HashMap<AssetId<Image>, Vec<Vec3>>,
}

/// 根据已解析的 glTF JSON 头部在 `World` 中立即生成场景骨架并收集后台读取任务。
pub(super) fn build_scene_skeleton(
    world: &mut World,
    parsed: &ParsedGltfHeader,
    rel_path: &str,
) -> Result<BuiltSkeleton, String> {
    let doc = &parsed.document;
    let scene = doc
        .default_scene()
        .or_else(|| doc.scenes().next())
        .ok_or_else(|| format!("{rel_path} 不含场景定义"))?;

    // 1. 统计每个 glTF texture 的色彩空间（baseColor/emissive = sRGB，其余数据图 = 线性）
    let tex_count = doc.textures().len();
    let mut tex_is_srgb = vec![false; tex_count];
    for mat in doc.materials() {
        let pbr = mat.pbr_metallic_roughness();
        if let Some(info) = pbr.base_color_texture() {
            tex_is_srgb[info.texture().index()] = true;
        }
        if let Some(info) = mat.emissive_texture() {
            tex_is_srgb[info.texture().index()] = true;
        }
    }

    // 2. 预分配贴图 Handle（按 (image_index, is_srgb, sampler_index) 去重）
    let mut texture_handles: Vec<Option<Handle<Image>>> = vec![None; tex_count];
    let mut image_key_map: ImageDedupMap = HashMap::new();
    let mut image_tasks: HashMap<AssetId<Image>, (Handle<Image>, ImageTask)> = HashMap::new();
    {
        let images_res = world
            .get_resource::<Assets<Image>>()
            .ok_or_else(|| "Assets<Image> 资源缺席".to_string())?;
        for tex in doc.textures() {
            let tex_idx = tex.index();
            let img = tex.source();
            let is_srgb = tex_is_srgb[tex_idx];
            let dedup_key = (img.index(), is_srgb, tex.sampler().index());
            if let Some((existing_handle, _)) = image_key_map.get(&dedup_key) {
                texture_handles[tex_idx] = Some(existing_handle.clone());
                continue;
            }
            let Some(source) = resolve_image_source(&img, &parsed.buffers, &parsed.base_dir) else {
                continue;
            };
            let handle = images_res.reserve_handle();
            let task = ImageTask {
                source,
                is_srgb,
                sampler: build_sampler_descriptor(&tex.sampler()),
            };
            image_tasks.insert(handle.id(), (handle.clone(), task.clone()));
            image_key_map.insert(dedup_key, (handle.clone(), task));
            texture_handles[tex_idx] = Some(handle);
        }
    }

    // 3. 立即生成全部 AshMaterial（首帧即带正确基色/自发光/粗糙度与占位贴图柄）；默认兜底材质按需懒建。
    let mut material_handles: Vec<Handle<AshMaterial>> =
        Vec::with_capacity(doc.materials().len());
    {
        let mut mats_res = world
            .get_resource_mut::<Assets<AshMaterial>>()
            .ok_or_else(|| "Assets<AshMaterial> 资源缺席".to_string())?;
        for mat in doc.materials() {
            material_handles.push(mats_res.add(build_ash_material(&mat, &texture_handles)));
        }
    }

    // 4. 预分配唯一 (mesh_idx, prim_idx) 的 Handle<Mesh> 与几何读取任务
    let mut prim_handles: HashMap<(usize, usize), Handle<Mesh>> = HashMap::new();
    let mut prim_tasks: HashMap<AssetId<Mesh>, (Handle<Mesh>, PrimitiveTask)> = HashMap::new();
    let mut prim_local_aabbs: HashMap<(usize, usize), (Vec3, Vec3)> = HashMap::new();
    {
        let meshes_res = world
            .get_resource::<Assets<Mesh>>()
            .ok_or_else(|| "Assets<Mesh> 资源缺席".to_string())?;
        for mesh in doc.meshes() {
            for prim in mesh.primitives() {
                let key = (mesh.index(), prim.index());
                let task = match extract_primitive_task(&prim, &parsed.buffers) {
                    Ok(t) => t,
                    Err(e) => {
                        warn!("[stream] mesh {} prim {} 切片提取失败({e})，跳过", key.0, key.1);
                        continue;
                    }
                };
                if let Some(aabb) = primitive_json_aabb(&prim) {
                    prim_local_aabbs.insert(key, aabb);
                }
                let handle = meshes_res.reserve_handle();
                prim_tasks.insert(handle.id(), (handle.clone(), task));
                prim_handles.insert(key, handle);
            }
        }
    }

    // 5. 遍历场景节点树：立即搭建完整骨架并累加世界包围盒
    let scene_name = scene
        .name()
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("Scene{}", scene.index()));
    let root_entity = world
        .spawn((
            Transform::IDENTITY,
            Name::new(scene_name),
            ManagedSceneRoot::new(rel_path),
        ))
        .id();

    let mut total_nodes = 0usize;
    let mut total_primitives = 0usize;
    let mut world_min = Vec3::splat(f32::INFINITY);
    let mut world_max = Vec3::splat(f32::NEG_INFINITY);
    let mut mesh_centers: HashMap<AssetId<Mesh>, Vec<Vec3>> = HashMap::new();
    let mut image_centers: HashMap<AssetId<Image>, Vec<Vec3>> = HashMap::new();
    let mat_image_ids: Vec<Vec<AssetId<Image>>> = doc
        .materials()
        .map(|mat| collect_material_image_ids(&mat, &texture_handles))
        .collect();

    let mut default_material: Option<Handle<AshMaterial>> = None;
    let mut visited_nodes: HashSet<usize> = HashSet::new();
    let mut spawn_ctx = SpawnCtx {
        prim_handles: &prim_handles,
        prim_local_aabbs: &prim_local_aabbs,
        material_handles: &material_handles,
        default_material: &mut default_material,
        mat_image_ids: &mat_image_ids,
        total_nodes: &mut total_nodes,
        total_primitives: &mut total_primitives,
        world_min: &mut world_min,
        world_max: &mut world_max,
        mesh_centers: &mut mesh_centers,
        image_centers: &mut image_centers,
    };
    for node in scene.nodes() {
        if let Err(e) = spawn_node_recursive(
            world,
            &node,
            root_entity,
            Mat4::IDENTITY,
            0,
            &mut visited_nodes,
            &mut spawn_ctx,
        ) {
            if world.get_entity(root_entity).is_ok() {
                world.despawn(root_entity);
            }
            return Err(e);
        }
    }

    let scene_aabb = (world_min.is_finite() && world_max.is_finite())
        .then_some((world_min, world_max));
    Ok(BuiltSkeleton {
        root_entity,
        total_nodes,
        total_primitives,
        scene_aabb,
        prim_tasks,
        image_tasks,
        mesh_centers,
        image_centers,
    })
}

/// 按与 `auto_frame_scene` 同口径反解首帧自动取景机位，用于让最近视野内的物体最先流式加载。
pub(super) fn estimate_auto_frame_camera_pos(min: Vec3, max: Vec3) -> Vec3 {
    let center = (min + max) * 0.5;
    let diagonal = (max - min).length();
    let fov_y = 45.0_f32.to_radians();
    let radius = (0.5 * diagonal / bevy::math::ops::tan(fov_y * 0.5)).max(0.05) * 1.25;
    let pitch = 30.0_f32.to_radians();
    let offset = Vec3::new(
        0.0,
        radius * bevy::math::ops::sin(pitch),
        radius * bevy::math::ops::cos(pitch),
    );
    center + offset
}

struct SpawnCtx<'a> {
    prim_handles: &'a HashMap<(usize, usize), Handle<Mesh>>,
    prim_local_aabbs: &'a HashMap<(usize, usize), (Vec3, Vec3)>,
    material_handles: &'a [Handle<AshMaterial>],
    default_material: &'a mut Option<Handle<AshMaterial>>,
    mat_image_ids: &'a [Vec<AssetId<Image>>],
    total_nodes: &'a mut usize,
    total_primitives: &'a mut usize,
    world_min: &'a mut Vec3,
    world_max: &'a mut Vec3,
    mesh_centers: &'a mut HashMap<AssetId<Mesh>, Vec<Vec3>>,
    image_centers: &'a mut HashMap<AssetId<Image>, Vec<Vec3>>,
}

fn spawn_node_recursive(
    world: &mut World,
    node: &gltf::Node<'_>,
    parent: Entity,
    parent_world: Mat4,
    depth: usize,
    visited: &mut HashSet<usize>,
    ctx: &mut SpawnCtx<'_>,
) -> Result<(), String> {
    if depth > TREE_MAX_DEPTH {
        return Err(format!("glTF 节点层级超过上限 {TREE_MAX_DEPTH}"));
    }
    if !visited.insert(node.index()) {
        return Err(format!("glTF 节点 #{} 存在循环引用", node.index()));
    }

    *ctx.total_nodes += 1;
    let local_tf = node_transform(node);
    let node_world = parent_world * local_tf.to_matrix();
    let node_name = node
        .name()
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("GltfNode{}", node.index()));
    let node_entity = world
        .spawn((local_tf, Name::new(node_name), ChildOf(parent)))
        .id();

    if let Some(mesh) = node.mesh() {
        for prim in mesh.primitives() {
            let key = (mesh.index(), prim.index());
            let Some(mesh_handle) = ctx.prim_handles.get(&key) else {
                continue;
            };
            let mat_idx = prim.material().index();
            let mat_handle = if let Some(h) = mat_idx.and_then(|i| ctx.material_handles.get(i)) {
                h.clone()
            } else {
                if ctx.default_material.is_none() {
                    let mut mats_res = world
                        .get_resource_mut::<Assets<AshMaterial>>()
                        .ok_or_else(|| "Assets<AshMaterial> 资源缺席".to_string())?;
                    *ctx.default_material = Some(mats_res.add(AshMaterial::default()));
                }
                ctx.default_material
                    .clone()
                    .ok_or_else(|| "默认兜底材质创建失败".to_string())?
            };
            let prim_name = mesh
                .name()
                .map(|n| format!("{n}.{}", prim.index()))
                .unwrap_or_else(|| format!("Mesh{}.Prim{}", mesh.index(), prim.index()));
            world.spawn((
                Mesh3d(mesh_handle.clone()),
                AshMeshMaterial(mat_handle),
                Transform::IDENTITY,
                Name::new(prim_name),
                ChildOf(node_entity),
            ));
            *ctx.total_primitives += 1;

            let center = if let Some(&(lmin, lmax)) = ctx.prim_local_aabbs.get(&key) {
                let (wmin, wmax) =
                    conservative_world_aabb(&node_world, lmin.to_array(), lmax.to_array());
                let wmin_v = Vec3::from_array(wmin);
                let wmax_v = Vec3::from_array(wmax);
                *ctx.world_min = ctx.world_min.min(wmin_v);
                *ctx.world_max = ctx.world_max.max(wmax_v);
                (wmin_v + wmax_v) * 0.5
            } else {
                node_world.w_axis.truncate()
            };
            ctx.mesh_centers
                .entry(mesh_handle.id())
                .or_default()
                .push(center);
            if let Some(mi) = mat_idx
                && let Some(img_ids) = ctx.mat_image_ids.get(mi)
            {
                for &img_id in img_ids {
                    ctx.image_centers.entry(img_id).or_default().push(center);
                }
            }
        }
    }

    for child in node.children() {
        spawn_node_recursive(world, &child, node_entity, node_world, depth + 1, visited, ctx)?;
    }
    visited.remove(&node.index());
    Ok(())
}

fn node_transform(node: &gltf::Node<'_>) -> Transform {
    let (t, r, s) = node.transform().decomposed();
    Transform {
        translation: Vec3::from_array(t),
        rotation: Quat::from_xyzw(r[0], r[1], r[2], r[3]),
        scale: Vec3::from_array(s),
    }
}

fn primitive_json_aabb(prim: &gltf::Primitive<'_>) -> Option<(Vec3, Vec3)> {
    let acc = prim.get(&gltf::Semantic::Positions)?;
    let min_val = acc.min()?;
    let max_val = acc.max()?;
    let min_arr = min_val.as_array()?;
    let max_arr = max_val.as_array()?;
    if min_arr.len() < 3 || max_arr.len() < 3 {
        return None;
    }
    let min = Vec3::new(
        min_arr[0].as_f64()? as f32,
        min_arr[1].as_f64()? as f32,
        min_arr[2].as_f64()? as f32,
    );
    let max = Vec3::new(
        max_arr[0].as_f64()? as f32,
        max_arr[1].as_f64()? as f32,
        max_arr[2].as_f64()? as f32,
    );
    Some((min, max))
}

fn resolve_image_source(
    img: &gltf::Image<'_>,
    buffers: &[BufferSource],
    base_dir: &Path,
) -> Option<ImageDataSource> {
    match img.source() {
        gltf::image::Source::View { view, mime_type } => {
            let src = buffers.get(view.buffer().index())?;
            let rel_offset = view.offset() as u64;
            let byte_len = view.length();
            if rel_offset + byte_len as u64 > src.byte_len {
                return None;
            }
            Some(ImageDataSource::BufferSlice {
                path: src.path.clone(),
                file_offset: src.base_offset + rel_offset,
                byte_len,
                mime_type: mime_type.to_string(),
            })
        }
        gltf::image::Source::Uri { uri, .. } => {
            if uri.starts_with("data:") {
                return None;
            }
            Some(ImageDataSource::ExternalFile(
                base_dir.join(percent_decode_uri(uri)),
            ))
        }
    }
}

fn build_sampler_descriptor(sampler: &gltf::texture::Sampler<'_>) -> ImageSamplerDescriptor {
    let mut desc = ImageSamplerDescriptor::linear();
    desc.address_mode_u = map_wrap(sampler.wrap_s());
    desc.address_mode_v = map_wrap(sampler.wrap_t());
    if let Some(mag) = sampler.mag_filter() {
        desc.mag_filter = match mag {
            gltf::texture::MagFilter::Nearest => ImageFilterMode::Nearest,
            gltf::texture::MagFilter::Linear => ImageFilterMode::Linear,
        };
    }
    if let Some(min) = sampler.min_filter() {
        desc.min_filter = match min {
            gltf::texture::MinFilter::Nearest
            | gltf::texture::MinFilter::NearestMipmapNearest
            | gltf::texture::MinFilter::NearestMipmapLinear => ImageFilterMode::Nearest,
            gltf::texture::MinFilter::Linear
            | gltf::texture::MinFilter::LinearMipmapNearest
            | gltf::texture::MinFilter::LinearMipmapLinear => ImageFilterMode::Linear,
        };
        desc.mipmap_filter = match min {
            gltf::texture::MinFilter::Nearest
            | gltf::texture::MinFilter::Linear
            | gltf::texture::MinFilter::NearestMipmapNearest
            | gltf::texture::MinFilter::LinearMipmapNearest => ImageFilterMode::Nearest,
            gltf::texture::MinFilter::NearestMipmapLinear
            | gltf::texture::MinFilter::LinearMipmapLinear => ImageFilterMode::Linear,
        };
    }
    desc
}

fn map_wrap(mode: gltf::texture::WrappingMode) -> ImageAddressMode {
    match mode {
        gltf::texture::WrappingMode::ClampToEdge => ImageAddressMode::ClampToEdge,
        gltf::texture::WrappingMode::Repeat => ImageAddressMode::Repeat,
        gltf::texture::WrappingMode::MirroredRepeat => ImageAddressMode::MirrorRepeat,
    }
}

fn build_ash_material(
    mat: &gltf::Material<'_>,
    textures: &[Option<Handle<Image>>],
) -> AshMaterial {
    let pbr = mat.pbr_metallic_roughness();
    let color = pbr.base_color_factor();
    let pick = |idx: usize| textures.get(idx).cloned().flatten();
    let base_color_texture = pbr.base_color_texture().and_then(|i| pick(i.texture().index()));
    let metallic_roughness_texture = pbr
        .metallic_roughness_texture()
        .and_then(|i| pick(i.texture().index()));
    let normal_map_texture = mat.normal_texture().and_then(|i| pick(i.texture().index()));
    let occlusion_texture = mat
        .occlusion_texture()
        .and_then(|i| pick(i.texture().index()));
    let emissive_texture = mat
        .emissive_texture()
        .and_then(|i| pick(i.texture().index()));
    let e = mat.emissive_factor();
    let emissive_strength = mat.emissive_strength().unwrap_or(1.0);
    let emissive = LinearRgba::rgb(e[0], e[1], e[2]) * emissive_strength;
    let alpha_mode = match mat.alpha_mode() {
        gltf::material::AlphaMode::Opaque => AlphaMode::Opaque,
        gltf::material::AlphaMode::Mask => AlphaMode::Mask(mat.alpha_cutoff().unwrap_or(0.5)),
        gltf::material::AlphaMode::Blend => AlphaMode::Blend,
    };
    let reflectance = mat
        .specular()
        .map(|s| (s.specular_factor() * 0.5).clamp(0.0, 1.0))
        .unwrap_or(0.5);
    AshMaterial {
        base_color: Color::linear_rgba(color[0], color[1], color[2], color[3]),
        base_color_texture,
        perceptual_roughness: pbr.roughness_factor(),
        metallic: pbr.metallic_factor(),
        metallic_roughness_texture,
        normal_map_texture,
        occlusion_texture,
        emissive,
        emissive_texture,
        reflectance,
        double_sided: mat.double_sided(),
        unlit: mat.unlit(),
        alpha_mode,
    }
}

fn collect_material_image_ids(
    mat: &gltf::Material<'_>,
    textures: &[Option<Handle<Image>>],
) -> Vec<AssetId<Image>> {
    let pbr = mat.pbr_metallic_roughness();
    let indices = [
        pbr.base_color_texture().map(|i| i.texture().index()),
        pbr.metallic_roughness_texture()
            .map(|i| i.texture().index()),
        mat.normal_texture().map(|i| i.texture().index()),
        mat.occlusion_texture().map(|i| i.texture().index()),
        mat.emissive_texture().map(|i| i.texture().index()),
    ];
    indices
        .into_iter()
        .flatten()
        .filter_map(|idx| textures.get(idx).and_then(|h| h.as_ref()).map(Handle::id))
        .collect()
}
