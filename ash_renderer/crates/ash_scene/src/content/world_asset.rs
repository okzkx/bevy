//! 场景进场：WorldAsset 的 load 请求与到货统计，零 Vulkan 代码。
//!
//! 进场本身只有三行（load + spawn + 轮询到货）；三个"禁渲染补位"
//! （ImageLoader 注册、反射注册、资产根路径）。

use bevy::{
    asset::AssetPath,
    ecs::system::SystemParam,
    image::Image,
    prelude::*,
};

use ash_macros::system;

use super::PendingReport;
use ash_common::material::{AshMaterial, AshMeshMaterial};
use crate::mechanism::{launch_gltf_scene, GltfStreamConfig, SceneLoaderMode};

/// 默认场景：Sponza 在 assets/ 下的相对路径（1 gltf + 1 bin + 69 贴图；节点
/// scale 0.008 把 ~3700 单位的源模型缩到 ~30×12×18 米世界尺寸；1 mesh 拆
/// 103 primitive，25 材质全带 baseColor+metallicRoughness，69 张贴图全部被引用）。
const SPONZA: &str = "scenes/indoor/sponza/glTF/Sponza.gltf";

/// 启动参数 `--scene <路径>`：指定进场场景（相对 assets/，.gltf/.glb 均可），
/// 不给或缺值时回退默认 Sponza。只改 Startup 进场请求；BRP
/// `ash_renderer/load_world` 是运行期叠加口，与本参数无关。
fn scene_override() -> Option<String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let idx = args.iter().position(|a| a == "--scene")?;
    match args.get(idx + 1).filter(|v| !v.starts_with("--")) {
        Some(v) => Some(v.clone()),
        None => {
            warn!("--scene 缺值，回退默认 Sponza");
            None
        }
    }
}

/// 解析 `--scene` 参数：无效路径回退默认 Sponza，并返回是否真的偏离了默认场景，
/// 以及（可选的）解析错误说明供调用方打 warn。
fn resolve_scene_path(
    raw: Option<String>,
) -> (String, Option<AssetPath<'static>>, bool, Option<String>) {
    let Some(raw) = raw else {
        return (SPONZA.to_string(), None, false, None);
    };
    match AssetPath::try_parse(&raw).map(AssetPath::into_owned) {
        Ok(asset_path) => {
            let overridden = raw != SPONZA;
            (raw, Some(asset_path), overridden, None)
        }
        Err(e) => (SPONZA.to_string(), None, false, Some(format!("{raw}: {e}"))),
    }
}

/// 进场实际生效的场景覆盖标记（供 `report_scene_arrival` 与实际请求口径一致）。
#[derive(Resource)]
pub(super) struct LoadedSceneState {
    overridden: bool,
}

/// 场景进场请求（Startup）：默认走轻量流式分批进场器（秒读 JSON 骨架 + 后台按视距建网格与解码贴图），
/// 支持 `--scene-loader legacy` 切回原 Bevy `#Scene0` 整包加载作对照；遇到不支持扩展或骨骼动画自动回退。
#[system]
pub(super) fn load_scene(world: &mut World) {
    // 坑：String → AssetPath 的 From 解析失败会 panic（`AssetPath::parse` 内部 unwrap），
    // --scene 是用户输入，必须 try_parse；非法路径按"缺值回退"同一策略回默认 Sponza。
    let (path, _parsed, overridden, err) = resolve_scene_path(scene_override());
    if let Some(detail) = err {
        warn!("--scene 路径非法（{detail}），回退默认 Sponza");
    }
    let mode = world
        .get_resource::<GltfStreamConfig>()
        .map(|cfg| cfg.default_mode)
        .unwrap_or(SceneLoaderMode::Stream);
    // 默认 Sponza 已知进场机位，直接用来按距相机近→远排流式优先级；自定义场景由 JSON 包围盒估算自动机位
    let cam_hint = (!overridden).then_some(super::camera::DEFAULT_SPONZA_CAMERA_POS);
    world.insert_resource(LoadedSceneState { overridden });
    if overridden {
        // 非默认场景：实体到齐或 JSON 包围盒就绪后自动取景（默认机位是按 Sponza 中庭反解的）。
        world.insert_resource(super::camera::SceneAutoFrame::request());
    }
    match launch_gltf_scene(world, &path, mode, cam_hint) {
        Ok(outcome) => {
            info!(
                "[scene] 场景进场：已按 {} 模式启动 {path}（根实体 {:?}）",
                outcome.mode, outcome.root_entity
            );
        }
        Err(e) => {
            warn!("[scene] 场景进场 {path} 发起失败（{e}）");
        }
    }
}

/// 到货统计读取的资产容器组。
#[derive(SystemParam)]
pub(super) struct ArrivalAssets<'w> {
    meshes: Res<'w, Assets<Mesh>>,
    std_materials: Res<'w, Assets<AshMaterial>>,
    images: Res<'w, Assets<Image>>,
}

/// 到货报告（Update，报一次即歇）：primitive 实体出现 = 实体树已展开，
/// 此刻的容器统计就是三个补位的实际生效证据。超时未见实体 warn 一次
///（加载失败不是本系统可修的，根因看资产侧错误日志），帧循环照常。
#[system]
pub(super) fn report_scene_arrival(
    mut state: Local<PendingReport>,
    time: Res<Time>,
    loaded: Option<Res<LoadedSceneState>>,
    assets: ArrivalAssets,
    primitives: Query<(), With<Mesh3d>>,
    with_material: Query<(), (With<Mesh3d>, With<AshMeshMaterial>)>,
) {
    if state.done {
        return;
    }
    let total = primitives.iter().count();
    if total == 0 {
        if state.timed_out(time.delta_secs()) {
            warn!("场景进场 10s 未见 primitive 实体——资产路径/loader/依赖链有问题，根因看上方加载错误日志");
        }
        return;
    }
    let with_material = with_material.iter().count();
    if loaded.is_some_and(|s| s.overridden) {
        info!(
            "[scene] 场景进场到货（--scene 自定义，无期望值）：primitive 实体 {total}，带 MeshMaterial3d {with_material}/{total}；容器——Mesh {}、StandardMaterial {}、Image {}",
            assets.meshes.len(),
            assets.std_materials.len(),
            assets.images.len(),
        );
    } else {
        info!(
            "[scene] 场景进场到货：primitive 实体 {total}（期望 103），带 MeshMaterial3d {with_material}/{total}（期望 103/103）；容器——Mesh {}（期望 103 = 每 primitive 一份）、StandardMaterial {}（期望 25 = 每材质一份，兜底 DefaultMaterial 无人持柄不驻留）、Image {}（期望 71 = 内置 2 + 文件 69）",
            assets.meshes.len(),
            assets.std_materials.len(),
            assets.images.len(),
        );
    }
    state.done = true;
}

#[cfg(test)]
mod tests {
    use super::{resolve_scene_path, SPONZA};

    /// S4-7：非法 `--scene` 参数必须把路径回退为默认 SPONZA 且 overridden=false。
    #[test]
    fn invalid_scene_override_falls_back_to_sponza() {
        let (path, parsed, overridden, err) = resolve_scene_path(Some("file.gltf#".into()));
        assert_eq!(path, SPONZA);
        assert!(parsed.is_none());
        assert!(!overridden);
        assert!(err.is_some());

        let (valid_path, valid_parsed, valid_overridden, valid_err) =
            resolve_scene_path(Some("scenes/outdoor/emerald_square_day/EmeraldSquare_Day.gltf".into()));
        assert_eq!(valid_path, "scenes/outdoor/emerald_square_day/EmeraldSquare_Day.gltf");
        assert!(valid_parsed.is_some());
        assert!(valid_overridden);
        assert!(valid_err.is_none());

        let (default_path, _, default_overridden, default_err) =
            resolve_scene_path(Some(SPONZA.into()));
        assert_eq!(default_path, SPONZA);
        assert!(!default_overridden);
        assert!(default_err.is_none());
    }
}
