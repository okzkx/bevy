//! 轻量 glTF/glb 流式分批进场协调器：
//! 1. 调用 [`super::gltf_skeleton_builder`] 秒读 JSON 头部搭建节点骨架、材质与预占位句柄；
//! 2. 按距相机由近到远把网格与贴图分别投递至 [`super::gltf_stream_workers::StreamWorkerPools`]；
//! 3. `tick_gltf_streams` 每帧在 `Update` 按时间与数量预算把后台产物合流写入 `Assets<Mesh>` / `Assets<Image>`。
//!
//! 不支持的特性自动无缝回退 Bevy 原 `#Scene0` 整包路径。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use ash_macros::system;
use bevy::{
    asset::{AssetId, AssetPath, AssetServer},
    gltf::GltfAssetLabel,
    prelude::*,
    world_serialization::WorldAssetRoot,
};

use crate::mechanism::assets::asset_readiness::AssetReadiness;

use super::{
    gltf_header::parse_header_only,
    gltf_skeleton_builder::{build_scene_skeleton, estimate_auto_frame_camera_pos},
    gltf_stream_config::{GltfStreamConfig, SceneLoaderMode},
    gltf_stream_workers::{ImageWorkItem, MeshWorkItem, StreamWorkerPools},
    managed_scene_root::ManagedSceneRoot,
    scene_reset_epoch::SceneResetEpoch,
    streaming_load_progress::StreamingLoadProgress,
};

/// 流式场景进场管理器资源（懒启后台工作池 + 代次令牌隔离 + 持有全部预占位强柄直到写入完成）。
#[derive(Resource, Default)]
pub struct GltfStreamManager {
    pools: Option<StreamWorkerPools>,
    /// 单调递增加载代次号：卸载旧场景时递增，拦截后台线程仍在收尾的旧代次产物防止串台。
    generation: u64,
    /// 正在等待后台返回的网格句柄（保活 AssetId，合流或取消后移除）。
    pending_meshes: HashMap<AssetId<Mesh>, Handle<Mesh>>,
    /// 正在等待后台返回的贴图句柄（保活 AssetId，合流或取消后移除）。
    pending_images: HashMap<AssetId<Image>, Handle<Image>>,
}

impl GltfStreamManager {
    fn pools_mut(&mut self) -> &mut StreamWorkerPools {
        self.pools.get_or_insert_with(StreamWorkerPools::spawn)
    }

    /// 当前流式加载代次号。
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 当前是否存在尚未合流完毕的在飞流式任务。
    #[must_use]
    pub fn has_in_flight(&self) -> bool {
        !self.pending_meshes.is_empty() || !self.pending_images.is_empty()
    }

    /// 推进加载代次、清空排队任务并释放全部未合流的预占位强柄；返回 `(取消的在飞任务数, 新代次号)`。
    ///
    /// 已在后台工作线程中执行收尾的旧任务会在 [`tick_gltf_streams`] 按代次比对自动丢弃。
    pub fn cancel_all(&mut self) -> (usize, u64) {
        let pending_count = self.pending_meshes.len() + self.pending_images.len();
        self.generation = self.generation.wrapping_add(1);
        self.pending_meshes.clear();
        self.pending_images.clear();
        let drained = self
            .pools
            .as_ref()
            .map_or(0, StreamWorkerPools::clear_pending_and_ready);
        if pending_count > 0 || drained > 0 {
            info!(
                "[stream] 已取消流式加载任务：代次推进至 {}，撤回在飞句柄 {} 条，清空工作池积压 {} 条",
                self.generation, pending_count, drained
            );
        }
        (pending_count, self.generation)
    }
}

/// 流式进场请求结果：返回场景根实体与实际采用的模式。
pub struct StreamLaunchOutcome {
    pub root_entity: Entity,
    pub mode: &'static str,
}

/// 解析资产根下的真实文件路径（优先 cwd/assets，兼容 publish 与 cargo run 两种运行目录）。
#[must_use]
pub fn resolve_asset_file_path(rel_path: &str) -> PathBuf {
    let clean = rel_path.split('#').next().unwrap_or(rel_path);
    let cwd_candidate = Path::new("assets").join(clean);
    if cwd_candidate.exists() {
        return cwd_candidate;
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../assets")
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
    let had_in_flight = world
        .get_resource::<GltfStreamManager>()
        .is_some_and(GltfStreamManager::has_in_flight);

    if mode == SceneLoaderMode::Legacy {
        let root_entity = spawn_legacy_world_asset(world, rel_path)?;
        // 同代次仍有流式任务在飞时，不覆写活跃流式进度避免后续合流超 100% 或反转状态。
        if !had_in_flight
            && let Some(mut progress) = world.get_resource_mut::<StreamingLoadProgress>()
        {
            progress.set_legacy(rel_path.to_string(), None);
        }
        return Ok(StreamLaunchOutcome {
            root_entity,
            mode: "legacy",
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
            if !had_in_flight
                && let Some(mut progress) = world.get_resource_mut::<StreamingLoadProgress>()
            {
                progress.set_legacy(rel_path.to_string(), Some(reason));
            }
            return Ok(StreamLaunchOutcome {
                root_entity,
                mode: "fallback",
            });
        }
    };

    let skeleton = build_scene_skeleton(world, &parsed, rel_path)?;
    let sort_cam = camera_hint
        .or_else(|| {
            skeleton
                .scene_aabb
                .map(|(min, max)| estimate_auto_frame_camera_pos(min, max))
        })
        .unwrap_or(Vec3::ZERO);

    let meshes_total = skeleton.prim_tasks.len();
    let images_total = skeleton.image_tasks.len();
    {
        let mut manager = world.get_resource_or_init::<GltfStreamManager>();
        let generation = manager.generation;
        for (mesh_id, (handle, task)) in skeleton.prim_tasks {
            let priority = distance_priority(skeleton.mesh_centers.get(&mesh_id), sort_cam);
            manager.pending_meshes.insert(mesh_id, handle);
            manager.pools_mut().enqueue_mesh(
                priority,
                MeshWorkItem {
                    generation,
                    id: mesh_id,
                    task,
                },
            );
        }
        for (img_id, (handle, task)) in skeleton.image_tasks {
            let priority = distance_priority(skeleton.image_centers.get(&img_id), sort_cam);
            manager.pending_images.insert(img_id, handle);
            manager.pools_mut().enqueue_image(
                priority,
                ImageWorkItem {
                    generation,
                    id: img_id,
                    task,
                },
            );
        }
    }

    let skeleton_ms = started.elapsed().as_secs_f32() * 1000.0;
    if let Some(mut progress) = world.get_resource_mut::<StreamingLoadProgress>() {
        if had_in_flight && progress.loader_mode == "stream" {
            // 运行期叠加加载进活跃流式代次：累加总数与合并包围盒，保持 ready <= total 不超 100%。
            progress.active = true;
            progress.scene_path = rel_path.to_string();
            progress.skeleton_ms += skeleton_ms;
            progress.total_nodes += skeleton.total_nodes;
            progress.total_primitives += skeleton.total_primitives;
            progress.meshes_total += meshes_total;
            progress.images_total += images_total;
            progress.scene_aabb = match (progress.scene_aabb, skeleton.scene_aabb) {
                (Some((a_min, a_max)), Some((b_min, b_max))) => {
                    Some((a_min.min(b_min), a_max.max(b_max)))
                }
                (existing, added) => existing.or(added),
            };
        } else {
            *progress = StreamingLoadProgress {
                active: meshes_total > 0 || images_total > 0,
                scene_path: rel_path.to_string(),
                loader_mode: "stream",
                fallback_reason: None,
                skeleton_ms,
                total_nodes: skeleton.total_nodes,
                total_primitives: skeleton.total_primitives,
                meshes_ready: 0,
                meshes_total,
                meshes_failed: 0,
                images_ready: 0,
                images_total,
                images_failed: 0,
                scene_aabb: skeleton.scene_aabb,
            };
        }
    }
    info!(
        "[stream] 骨架秒出：{rel_path} 仅读 JSON 耗时 {skeleton_ms:.1} ms → 节点 {}、图元 {}、唯一网格 {meshes_total}、唯一贴图 {images_total}，后台按视距分批流式构建中",
        skeleton.total_nodes, skeleton.total_primitives,
    );
    Ok(StreamLaunchOutcome {
        root_entity: skeleton.root_entity,
        mode: "stream",
    })
}

fn distance_priority(centers: Option<&Vec<Vec3>>, sort_cam: Vec3) -> u32 {
    let min_dist = centers
        .and_then(|pts| {
            pts.iter()
                .map(|p| (*p - sort_cam).length())
                .min_by(f32::total_cmp)
        })
        .unwrap_or(10_000.0);
    (min_dist.clamp(0.0, 100_000.0) * 100.0) as u32
}

/// 每帧把后台建好的网格与解好的贴图按时间/数量预算合流写入 `Assets<Mesh>` / `Assets<Image>`。
#[system]
pub fn tick_gltf_streams(
    config: Res<GltfStreamConfig>,
    mut manager: ResMut<GltfStreamManager>,
    mut progress: ResMut<StreamingLoadProgress>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut readiness: ResMut<AssetReadiness>,
) {
    let GltfStreamManager {
        pools,
        generation,
        pending_meshes,
        pending_images,
    } = &mut *manager;
    let current_gen = *generation;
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
        let Some(msg) = pools.try_recv_mesh() else {
            break;
        };
        // 旧代次或已被撤回的延迟回包直接丢弃，绝不写进当前世界或消耗帧预算
        if msg.generation != current_gen || pending_meshes.remove(&msg.id).is_none() {
            continue;
        }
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
        let Some(msg) = pools.try_recv_image() else {
            break;
        };
        if msg.generation != current_gen || pending_images.remove(&msg.id).is_none() {
            continue;
        }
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
    Ok(world
        .spawn((WorldAssetRoot(handle), ManagedSceneRoot::new(rel_path)))
        .id())
}

/// 轻量 glTF 流式进场插件：初始化配置、进度与管理器资源，并在 `Update` 注册分帧合流系统。
pub struct AshGltfStreamPlugin;

impl Plugin for AshGltfStreamPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<GltfStreamConfig>()
            .init_resource::<StreamingLoadProgress>()
            .init_resource::<GltfStreamManager>()
            .init_resource::<SceneResetEpoch>()
            .add_systems(Update, tick_gltf_streams);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_sponza_skeleton_and_all_primitives_cleanly() {
        let rel = "scenes/indoor/sponza/glTF/Sponza.gltf";
        if !resolve_asset_file_path(rel).exists() {
            return;
        }
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<ash_common::material::AshMaterial>>();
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
                    while let Some(msg) = pools.try_recv_mesh() {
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
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(world.resource::<Assets<Mesh>>().len(), 103);
    }

    #[test]
    fn cancel_all_advances_generation_and_discards_stale_stream_results() {
        let rel = "scenes/indoor/sponza/glTF/Sponza.gltf";
        if !resolve_asset_file_path(rel).exists() {
            return;
        }
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<ash_common::material::AshMaterial>>()
            .init_resource::<Assets<Image>>()
            .init_resource::<AssetReadiness>()
            .add_plugins(AshGltfStreamPlugin);

        let _ = launch_gltf_scene(app.world_mut(), rel, SceneLoaderMode::Stream, None)
            .expect("Sponza 骨架启动应成功");
        let (canceled, next_gen) = app.world_mut().resource_mut::<GltfStreamManager>().cancel_all();
        assert_eq!(canceled, 103 + 69, "取消应计入全部待合流的网格与贴图句柄");
        assert_eq!(next_gen, 1);

        // 等待后台仍在执行收尾的少量旧代次任务回包后跑多轮 tick_gltf_streams，绝不可污染资产容器
        std::thread::sleep(std::time::Duration::from_millis(80));
        for _ in 0..8 {
            app.update();
        }
        assert_eq!(
            app.world().resource::<Assets<Mesh>>().len(),
            0,
            "旧代次网格回包必须被代次守卫彻底拦截"
        );
        assert_eq!(
            app.world().resource::<Assets<Image>>().len(),
            0,
            "旧代次贴图回包必须被代次守卫彻底拦截"
        );
        let prog = app.world().resource::<StreamingLoadProgress>();
        assert!(!prog.active);
        assert_eq!(prog.meshes_ready, 0);
        assert_eq!(prog.images_ready, 0);
    }
}
