//! 轻量 glTF/glb 流式分批进场管理器：
//! 1. 首帧仅读 JSON 头部（跳过数百 MB BIN），立刻生成完整节点层级、`StandardMaterial` 与
//!    预占位 `Handle<Mesh>` / `Handle<Image>`，并由 JSON `POSITION` min/max 立刻算出世界包围盒；
//! 2. 网格与贴图分别送入独立后台线程池（网格 1 线程 + 贴图多线程），均按距相机由近到远排序；
//! 3. `tick_gltf_streams` 每帧在 `Update` 按预算把后台产物插入 `Assets<Mesh>` / `Assets<Image>`，
//!    由既有账本与 `flush_uploads` 逐批显形。不支持的特性自动回退 Bevy 原 `GltfLoader`。

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use ash_macros::system;
use bevy::{
    asset::{AssetId, AssetPath, AssetServer},
    gltf::{gltf, GltfAssetLabel},
    image::{ImageAddressMode, ImageFilterMode, ImageSamplerDescriptor},
    pbr::{MeshMaterial3d, StandardMaterial},
    prelude::*,
    world_serialization::WorldAssetRoot,
};

use crate::scene::mechanism::assets::asset_readiness::AssetReadiness;

use super::{
    gltf_header::{parse_header_only, percent_decode_uri, BufferSource},
    gltf_image_reader::{decode_stream_image, ImageDataSource, ImageTask},
    gltf_mesh_reader::{extract_primitive_task, read_primitive_mesh, PrimitiveTask},
    gltf_stream_config::{GltfStreamConfig, SceneLoaderMode},
    streaming_load_progress::StreamingLoadProgress,
};

/// 后台队列条目（最小堆语义：priority 越小越先执行）。
struct PriorityJob<T> {
    priority: u32,
    seq: u64,
    payload: T,
}

impl<T> PartialEq for PriorityJob<T> {
    fn eq(&self, other: &Self) -> bool {
        self.priority == other.priority && self.seq == other.seq
    }
}
impl<T> Eq for PriorityJob<T> {}
impl<T> PartialOrd for PriorityJob<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl<T> Ord for PriorityJob<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .priority
            .cmp(&self.priority)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

struct WorkerQueue<T> {
    jobs: BinaryHeap<PriorityJob<T>>,
    shutdown: bool,
}

struct MeshWorkItem {
    id: AssetId<Mesh>,
    task: PrimitiveTask,
}

struct ImageWorkItem {
    id: AssetId<Image>,
    task: ImageTask,
}

struct MeshResult {
    id: AssetId<Mesh>,
    result: Result<Mesh, String>,
}

struct ImageResult {
    id: AssetId<Image>,
    result: Result<Image, String>,
}

/// 独立后台双池：网格独立通道保证永不被大图 PNG 解码堵住，贴图多线程并发解码。
struct StreamWorkerPools {
    mesh_shared: Arc<(Mutex<WorkerQueue<MeshWorkItem>>, Condvar)>,
    image_shared: Arc<(Mutex<WorkerQueue<ImageWorkItem>>, Condvar)>,
    mesh_rx: Mutex<mpsc::Receiver<MeshResult>>,
    image_rx: Mutex<mpsc::Receiver<ImageResult>>,
    workers: Vec<JoinHandle<()>>,
    next_seq: u64,
}

impl StreamWorkerPools {
    fn spawn() -> Self {
        let mesh_shared = Arc::new((
            Mutex::new(WorkerQueue {
                jobs: BinaryHeap::new(),
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let image_shared = Arc::new((
            Mutex::new(WorkerQueue {
                jobs: BinaryHeap::new(),
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let (mesh_tx, mesh_rx) = mpsc::channel();
        let (image_tx, image_rx) = mpsc::channel();
        let mut workers = Vec::new();

        // 2 条网格读取线程：按偏移 seek 读取顶点/索引极快，确保网格流永不被 PNG 解码阻塞
        for idx in 0..2 {
            let shared = Arc::clone(&mesh_shared);
            let tx = mesh_tx.clone();
            if let Ok(h) = thread::Builder::new()
                .name(format!("ash-gltf-mesh-{idx}"))
                .spawn(move || mesh_worker_loop(&shared, &tx))
            {
                workers.push(h);
            }
        }
        // 贴图解码线程池（按核心数 2~4 条，兼顾速度与主线程/BCn 池余量）
        let img_threads = thread::available_parallelism()
            .map(|n| (n.get() / 2).clamp(2, 4))
            .unwrap_or(2);
        for idx in 0..img_threads {
            let shared = Arc::clone(&image_shared);
            let tx = image_tx.clone();
            if let Ok(h) = thread::Builder::new()
                .name(format!("ash-gltf-img-{idx}"))
                .spawn(move || image_worker_loop(&shared, &tx))
            {
                workers.push(h);
            }
        }

        Self {
            mesh_shared,
            image_shared,
            mesh_rx: Mutex::new(mesh_rx),
            image_rx: Mutex::new(image_rx),
            workers,
            next_seq: 1,
        }
    }

    fn enqueue_mesh(&mut self, priority: u32, item: MeshWorkItem) {
        let seq = self.next_seq;
        self.next_seq += 1;
        let (lock, cvar) = &*self.mesh_shared;
        if let Ok(mut guard) = lock.lock() {
            guard.jobs.push(PriorityJob {
                priority,
                seq,
                payload: item,
            });
            cvar.notify_one();
        }
    }

    fn enqueue_image(&mut self, priority: u32, item: ImageWorkItem) {
        let seq = self.next_seq;
        self.next_seq += 1;
        let (lock, cvar) = &*self.image_shared;
        if let Ok(mut guard) = lock.lock() {
            guard.jobs.push(PriorityJob {
                priority,
                seq,
                payload: item,
            });
            cvar.notify_one();
        }
    }
}

impl Drop for StreamWorkerPools {
    fn drop(&mut self) {
        for shared in [
            (&self.mesh_shared.0 as &Mutex<WorkerQueue<MeshWorkItem>>, &self.mesh_shared.1),
        ] {
            if let Ok(mut guard) = shared.0.lock() {
                guard.shutdown = true;
                guard.jobs.clear();
                shared.1.notify_all();
            }
        }
        if let Ok(mut guard) = self.image_shared.0.lock() {
            guard.shutdown = true;
            guard.jobs.clear();
            self.image_shared.1.notify_all();
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

fn mesh_worker_loop(
    shared: &(Mutex<WorkerQueue<MeshWorkItem>>, Condvar),
    tx: &mpsc::Sender<MeshResult>,
) {
    let (lock, cvar) = shared;
    let mut files: HashMap<PathBuf, File> = HashMap::new();
    loop {
        let item = {
            let Ok(mut guard) = lock.lock() else {
                return;
            };
            loop {
                if guard.shutdown {
                    return;
                }
                if let Some(job) = guard.jobs.pop() {
                    break job.payload;
                }
                let Ok(next) = cvar.wait(guard) else {
                    return;
                };
                guard = next;
            }
        };
        let result = read_primitive_mesh(&item.task, &mut files);
        if tx
            .send(MeshResult {
                id: item.id,
                result,
            })
            .is_err()
        {
            return;
        }
    }
}

fn image_worker_loop(
    shared: &(Mutex<WorkerQueue<ImageWorkItem>>, Condvar),
    tx: &mpsc::Sender<ImageResult>,
) {
    let (lock, cvar) = shared;
    let mut files: HashMap<PathBuf, File> = HashMap::new();
    loop {
        let item = {
            let Ok(mut guard) = lock.lock() else {
                return;
            };
            loop {
                if guard.shutdown {
                    return;
                }
                if let Some(job) = guard.jobs.pop() {
                    break job.payload;
                }
                let Ok(next) = cvar.wait(guard) else {
                    return;
                };
                guard = next;
            }
        };
        let result = decode_stream_image(&item.task, &mut files);
        if tx
            .send(ImageResult {
                id: item.id,
                result,
            })
            .is_err()
        {
            return;
        }
    }
}

/// 流式场景进场管理器资源（懒启后台工作池 + 持有全部预占位强柄直到写入完成）。
#[derive(Resource, Default)]
pub struct GltfStreamManager {
    pools: Option<StreamWorkerPools>,
    /// 正在等待后台返回的网格句柄（保活 AssetId，合流后移除）。
    pending_meshes: HashMap<AssetId<Mesh>, Handle<Mesh>>,
    /// 正在等待后台返回的贴图句柄（保活 AssetId，合流后移除）。
    pending_images: HashMap<AssetId<Image>, Handle<Image>>,
}

impl GltfStreamManager {
    fn pools_mut(&mut self) -> &mut StreamWorkerPools {
        self.pools.get_or_insert_with(StreamWorkerPools::spawn)
    }
}

/// 贴图去重键：`(glTF 图像索引, 是否 sRGB, 采样器索引)`。
type ImageDedupKey = (usize, bool, Option<usize>);
type ImageDedupMap = HashMap<ImageDedupKey, (Handle<Image>, ImageTask)>;

/// 流式进场请求结果：返回场景根实体与实际采用的模式。
pub struct StreamLaunchOutcome {
    pub root_entity: Entity,
    pub mode: &'static str,
    #[allow(dead_code)]
    pub fallback_reason: Option<String>,
}

/// 解析资产根下的真实文件路径（优先 cwd/assets，兼容 publish 与 cargo run 两种运行目录）。
#[must_use]
pub(crate) fn resolve_asset_file_path(rel_path: &str) -> PathBuf {
    let clean = rel_path.split('#').next().unwrap_or(rel_path);
    let cwd_candidate = Path::new("assets").join(clean);
    if cwd_candidate.exists() {
        return cwd_candidate;
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../assets")
        .join(clean)
}

/// 发起场景进场：按 `mode` 选择轻量流式分批进场或原 Bevy `#Scene0` 整包路径；
/// 流式模式遇到骨骼蒙皮/变形目标/未覆盖扩展时自动无缝回退原整包路径，不阻塞、不报错退出。
///
/// # Errors
/// `Legacy` / 回退路径缺少 `AssetServer` 或路径非法。
pub fn launch_gltf_scene(
    world: &mut World,
    rel_path: &str,
    mode: SceneLoaderMode,
    camera_hint: Option<Vec3>,
) -> Result<StreamLaunchOutcome, String> {
    if mode == SceneLoaderMode::Legacy {
        let root_entity = spawn_legacy_world_asset(world, rel_path)?;
        if let Some(mut progress) = world.get_resource_mut::<StreamingLoadProgress>() {
            progress.set_legacy(rel_path.to_string(), None);
        }
        return Ok(StreamLaunchOutcome {
            root_entity,
            mode: "legacy",
            fallback_reason: None,
        });
    }

    let started = Instant::now();
    let abs_path = resolve_asset_file_path(rel_path);
    let parsed = match parse_header_only(&abs_path) {
        Ok(parsed) => parsed,
        Err(reject) => {
            let reason = reject.reason().to_string();
            warn!("[stream] {rel_path} 无法走流式快路径（{reason}），自动回退原 #Scene0 整包链路");
            let root_entity = spawn_legacy_world_asset(world, rel_path)?;
            if let Some(mut progress) = world.get_resource_mut::<StreamingLoadProgress>() {
                progress.set_legacy(rel_path.to_string(), Some(reason.clone()));
            }
            return Ok(StreamLaunchOutcome {
                root_entity,
                mode: "fallback",
                fallback_reason: Some(reason),
            });
        }
    };

    let doc = &parsed.document;
    let scene = doc
        .default_scene()
        .or_else(|| doc.scenes().next())
        .ok_or_else(|| format!("{rel_path} 不含场景定义"))?;

    // —— 1. 统计每个 glTF texture 的色彩空间（baseColor/emissive = sRGB，其余数据图 = 线性）——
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

    // —— 2. 预分配贴图 Handle（按 (image_index, is_srgb, sampler_index) 去重）——
    let mut texture_handles: Vec<Option<Handle<Image>>> = vec![None; tex_count];
    let mut image_key_map: ImageDedupMap = HashMap::new();
    let mut image_tasks_by_id: HashMap<AssetId<Image>, (Handle<Image>, ImageTask)> = HashMap::new();
    {
        let images_res = world
            .get_resource::<Assets<Image>>()
            .ok_or_else(|| "Assets<Image> 资源缺席".to_string())?;
        for tex in doc.textures() {
            let tex_idx = tex.index();
            let img = tex.source();
            let img_idx = img.index();
            let is_srgb = tex_is_srgb[tex_idx];
            let sampler_idx = tex.sampler().index();
            let dedup_key = (img_idx, is_srgb, sampler_idx);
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
            image_tasks_by_id.insert(handle.id(), (handle.clone(), task.clone()));
            image_key_map.insert(dedup_key, (handle.clone(), task));
            texture_handles[tex_idx] = Some(handle);
        }
    }

    // —— 3. 立即生成全部 StandardMaterial（首帧即带正确基色/自发光/粗糙度与占位贴图柄）——
    let mut material_handles: Vec<Handle<StandardMaterial>> =
        Vec::with_capacity(doc.materials().len());
    let default_material: Handle<StandardMaterial>;
    {
        let mut mats_res = world
            .get_resource_mut::<Assets<StandardMaterial>>()
            .ok_or_else(|| "Assets<StandardMaterial> 资源缺席".to_string())?;
        for mat in doc.materials() {
            let std_mat = build_standard_material(&mat, &texture_handles);
            material_handles.push(mats_res.add(std_mat));
        }
        default_material = mats_res.add(StandardMaterial::default());
    }

    // —— 4. 预分配唯一 (mesh_idx, prim_idx) 的 Handle<Mesh> 与几何读取任务 ——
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

    // —— 5. 遍历场景节点树：立即搭建完整骨架并累加世界包围盒 ——
    let scene_name = scene
        .name()
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("Scene{}", scene.index()));
    let root_entity = world
        .spawn((Transform::IDENTITY, Name::new(scene_name)))
        .id();

    let mut total_nodes = 0usize;
    let mut total_primitives = 0usize;
    let mut world_min = Vec3::splat(f32::INFINITY);
    let mut world_max = Vec3::splat(f32::NEG_INFINITY);
    let mut mesh_centers: HashMap<AssetId<Mesh>, Vec<Vec3>> = HashMap::new();
    let mut image_centers: HashMap<AssetId<Image>, Vec<Vec3>> = HashMap::new();

    // 预收集每个材质引用的贴图身份，方便按图元中心给贴图排距离优先级
    let mat_image_ids: Vec<Vec<AssetId<Image>>> = doc
        .materials()
        .map(|mat| collect_material_image_ids(&mat, &texture_handles))
        .collect();

    struct SpawnCtx<'a> {
        prim_handles: &'a HashMap<(usize, usize), Handle<Mesh>>,
        prim_local_aabbs: &'a HashMap<(usize, usize), (Vec3, Vec3)>,
        material_handles: &'a [Handle<StandardMaterial>],
        default_material: &'a Handle<StandardMaterial>,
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
        ctx: &mut SpawnCtx<'_>,
    ) {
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
                let mat_handle = mat_idx
                    .and_then(|i| ctx.material_handles.get(i))
                    .unwrap_or(ctx.default_material);
                let prim_name = mesh
                    .name()
                    .map(|n| format!("{n}.{}", prim.index()))
                    .unwrap_or_else(|| format!("Mesh{}.Prim{}", mesh.index(), prim.index()));
                world.spawn((
                    Mesh3d(mesh_handle.clone()),
                    MeshMaterial3d(mat_handle.clone()),
                    Transform::IDENTITY,
                    Name::new(prim_name),
                    ChildOf(node_entity),
                ));
                *ctx.total_primitives += 1;

                let center = if let Some(&(lmin, lmax)) = ctx.prim_local_aabbs.get(&key) {
                    let (wmin, wmax) = transform_aabb(node_world, lmin, lmax);
                    *ctx.world_min = ctx.world_min.min(wmin);
                    *ctx.world_max = ctx.world_max.max(wmax);
                    (wmin + wmax) * 0.5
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
            spawn_node_recursive(world, &child, node_entity, node_world, ctx);
        }
    }

    let mut spawn_ctx = SpawnCtx {
        prim_handles: &prim_handles,
        prim_local_aabbs: &prim_local_aabbs,
        material_handles: &material_handles,
        default_material: &default_material,
        mat_image_ids: &mat_image_ids,
        total_nodes: &mut total_nodes,
        total_primitives: &mut total_primitives,
        world_min: &mut world_min,
        world_max: &mut world_max,
        mesh_centers: &mut mesh_centers,
        image_centers: &mut image_centers,
    };
    for node in scene.nodes() {
        spawn_node_recursive(world, &node, root_entity, Mat4::IDENTITY, &mut spawn_ctx);
    }

    let scene_aabb = (world_min.is_finite() && world_max.is_finite())
        .then_some((world_min, world_max));

    // —— 6. 估算用于距离排序的相机位姿（非默认场景直接用 JSON 包围盒反解的自动机位！）——
    let sort_cam = camera_hint
        .or_else(|| scene_aabb.map(|(min, max)| estimate_auto_frame_camera_pos(min, max)))
        .unwrap_or(Vec3::ZERO);

    // —— 7. 按离相机由近到远投递后台网格与贴图任务 ——
    let meshes_total = prim_tasks.len();
    let images_total = image_tasks_by_id.len();
    {
        let mut manager = world.get_resource_or_init::<GltfStreamManager>();
        for (mesh_id, (handle, task)) in prim_tasks {
            let min_dist = mesh_centers
                .get(&mesh_id)
                .and_then(|pts| {
                    pts.iter()
                        .map(|p| (*p - sort_cam).length())
                        .min_by(f32::total_cmp)
                })
                .unwrap_or(10_000.0);
            let priority = (min_dist.clamp(0.0, 100_000.0) * 100.0) as u32;
            manager.pending_meshes.insert(mesh_id, handle);
            manager
                .pools_mut()
                .enqueue_mesh(priority, MeshWorkItem { id: mesh_id, task });
        }
        for (img_id, (handle, task)) in image_tasks_by_id {
            let min_dist = image_centers
                .get(&img_id)
                .and_then(|pts| {
                    pts.iter()
                        .map(|p| (*p - sort_cam).length())
                        .min_by(f32::total_cmp)
                })
                .unwrap_or(10_000.0);
            let priority = (min_dist.clamp(0.0, 100_000.0) * 100.0) as u32;
            manager.pending_images.insert(img_id, handle);
            manager
                .pools_mut()
                .enqueue_image(priority, ImageWorkItem { id: img_id, task });
        }
    }

    let skeleton_ms = started.elapsed().as_secs_f32() * 1000.0;
    if let Some(mut progress) = world.get_resource_mut::<StreamingLoadProgress>() {
        *progress = StreamingLoadProgress {
            active: meshes_total > 0 || images_total > 0,
            scene_path: rel_path.to_string(),
            loader_mode: "stream",
            fallback_reason: None,
            skeleton_ms,
            total_nodes,
            total_primitives,
            meshes_ready: 0,
            meshes_total,
            meshes_failed: 0,
            images_ready: 0,
            images_total,
            images_failed: 0,
            scene_aabb,
        };
    }
    info!(
        "[stream] 骨架秒出：{rel_path} 仅读 JSON 耗时 {skeleton_ms:.1} ms → 节点 {total_nodes}、图元 {total_primitives}、唯一网格 {meshes_total}、唯一贴图 {images_total}，后台按视距分批流式构建中"
    );
    Ok(StreamLaunchOutcome {
        root_entity,
        mode: "stream",
        fallback_reason: None,
    })
}

/// 每帧把后台建好的网格与解好的贴图按时间/数量预算合流写入 `Assets<Mesh>` / `Assets<Image>`。
#[system]
pub(crate) fn tick_gltf_streams(
    config: Res<GltfStreamConfig>,
    mut manager: ResMut<GltfStreamManager>,
    mut progress: ResMut<StreamingLoadProgress>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut readiness: ResMut<AssetReadiness>,
) {
    let GltfStreamManager {
        pools,
        pending_meshes,
        pending_images,
    } = &mut *manager;
    let Some(pools) = pools.as_ref() else {
        return;
    };
    let started = Instant::now();
    let budget_ms = config.insert_budget_ms.max(0.5);
    let mut inserted_meshes = 0usize;
    let mut inserted_images = 0usize;

    while inserted_meshes < config.meshes_per_frame.max(1) {
        if inserted_meshes > 0 && started.elapsed().as_secs_f32() * 1000.0 >= budget_ms {
            break;
        }
        let msg = pools
            .mesh_rx
            .lock()
            .ok()
            .and_then(|rx| rx.try_recv().ok());
        let Some(msg) = msg else {
            break;
        };
        pending_meshes.remove(&msg.id);
        match msg.result {
            Ok(mesh) => {
                let _ = meshes.insert(msg.id, mesh);
                progress.meshes_ready += 1;
                inserted_meshes += 1;
            }
            Err(e) => {
                warn!("[stream] 网格 {:?} 流式构建失败({e})，跳过该资产", msg.id);
                readiness.expel_mesh(msg.id);
                progress.meshes_failed += 1;
            }
        }
    }

    while inserted_images < config.images_per_frame.max(1) {
        if inserted_images > 0 && started.elapsed().as_secs_f32() * 1000.0 >= budget_ms {
            break;
        }
        let msg = pools
            .image_rx
            .lock()
            .ok()
            .and_then(|rx| rx.try_recv().ok());
        let Some(msg) = msg else {
            break;
        };
        pending_images.remove(&msg.id);
        match msg.result {
            Ok(image) => {
                let _ = images.insert(msg.id, image);
                progress.images_ready += 1;
                inserted_images += 1;
            }
            Err(e) => {
                warn!("[stream] 贴图 {:?} 流式解码失败({e})，跳过该资产", msg.id);
                readiness.expel_image(msg.id);
                progress.images_failed += 1;
            }
        }
    }

    let still_active = !pending_meshes.is_empty() || !pending_images.is_empty();
    if progress.active && !still_active {
        info!(
            "[stream] 流式进场全部到齐：{} 网格 {}/{}（失败 {}）、贴图 {}/{}（失败 {}）",
            progress.scene_path,
            progress.meshes_ready,
            progress.meshes_total,
            progress.meshes_failed,
            progress.images_ready,
            progress.images_total,
            progress.images_failed,
        );
    }
    progress.active = still_active;
}

/// 原整包加载兜底路径（保留与 Bevy `GltfLoader` 完全一致的行为）。
fn spawn_legacy_world_asset(world: &mut World, rel_path: &str) -> Result<Entity, String> {
    let parsed = AssetPath::try_parse(rel_path)
        .map(AssetPath::into_owned)
        .map_err(|e| format!("资产路径非法 {rel_path}: {e}"))?;
    let handle = world
        .get_resource::<AssetServer>()
        .ok_or_else(|| "AssetServer 资源缺席".to_string())?
        .load(GltfAssetLabel::Scene(0).from_asset(parsed));
    Ok(world.spawn(WorldAssetRoot(handle)).id())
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

/// 将局部包围盒的 8 个角点经世界矩阵变换后包成保守世界包围盒。
fn transform_aabb(m: Mat4, min: Vec3, max: Vec3) -> (Vec3, Vec3) {
    let mut out_min = Vec3::splat(f32::INFINITY);
    let mut out_max = Vec3::splat(f32::NEG_INFINITY);
    for dx in [min.x, max.x] {
        for dy in [min.y, max.y] {
            for dz in [min.z, max.z] {
                let p = m.transform_point3(Vec3::new(dx, dy, dz));
                out_min = out_min.min(p);
                out_max = out_max.max(p);
            }
        }
    }
    (out_min, out_max)
}

/// 按与 `auto_frame_scene` 同口径反解首帧自动取景机位，用于让最近视野内的物体最先流式加载。
fn estimate_auto_frame_camera_pos(min: Vec3, max: Vec3) -> Vec3 {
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

fn build_standard_material(
    mat: &gltf::Material<'_>,
    textures: &[Option<Handle<Image>>],
) -> StandardMaterial {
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
    StandardMaterial {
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
        ..Default::default()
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

/// 轻量 glTF 流式进场插件：初始化配置、进度与管理器资源，并在 `Update` 注册分帧合流系统。
pub struct AshGltfStreamPlugin;

impl Plugin for AshGltfStreamPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<GltfStreamConfig>()
            .init_resource::<StreamingLoadProgress>()
            .init_resource::<GltfStreamManager>()
            .add_systems(Update, tick_gltf_streams);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_sponza_skeleton_and_all_primitives_cleanly() {
        let rel = "sponza/glTF/Sponza.gltf";
        if !resolve_asset_file_path(rel).exists() {
            return;
        }
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<StandardMaterial>>();
        world.init_resource::<Assets<Image>>();
        world.init_resource::<GltfStreamConfig>();
        world.init_resource::<StreamingLoadProgress>();
        world.init_resource::<GltfStreamManager>();
        world.init_resource::<AssetReadiness>();

        let outcome = launch_gltf_scene(&mut world, rel, SceneLoaderMode::Stream, None)
            .expect("Sponza 流式骨架应立即成功");
        assert_eq!(outcome.mode, "stream");

        let progress = world.resource::<StreamingLoadProgress>().clone();
        assert_eq!(progress.total_primitives, 103);
        assert_eq!(progress.meshes_total, 103);
        assert_eq!(progress.images_total, 69);
        assert!(progress.scene_aabb.is_some());

        // 验证后台线程池可完整产出全部 103 份网格并写入 Assets<Mesh>
        let deadline = Instant::now() + std::time::Duration::from_secs(15);
        while world.resource::<StreamingLoadProgress>().meshes_ready < 103 {
            assert!(Instant::now() < deadline, "Sponza 网格流式构建超时");
            let got = {
                let mut mgr = world.resource_mut::<GltfStreamManager>();
                let GltfStreamManager {
                    pools,
                    pending_meshes,
                    ..
                } = &mut *mgr;
                let mut got = Vec::new();
                if let Some(pools) = pools.as_ref() {
                    while let Some(msg) = pools.mesh_rx.lock().ok().and_then(|rx| rx.try_recv().ok()) {
                        pending_meshes.remove(&msg.id);
                        got.push(msg);
                    }
                }
                got
            };
            for msg in got {
                let mesh = msg.result.expect("Sponza 每个 primitive 都应合法解码");
                let _ = world.resource_mut::<Assets<Mesh>>().insert(msg.id, mesh);
                world.resource_mut::<StreamingLoadProgress>().meshes_ready += 1;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(world.resource::<Assets<Mesh>>().len(), 103);
    }
}
