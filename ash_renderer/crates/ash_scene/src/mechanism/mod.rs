//! ECS 侧的渲染数据维护、宿主适配、交互与场景生成能力，不含 Vulkan 代码。
//!
//! | 目录 | 内容 |
//! |---|---|
//! | [`assets`] | 跨帧账本、资产事件、驻留管理、LOD 登记与 DrawList 组装 |
//! | [`host`] | 渲染插件补位、相机策略与可见性策略 |
//! | [`interaction`] | 指针仲裁、相机控制与日光控制 |
//! | [`editing`] | 对象/资产/Transform 操作与场景树索引 |
//! | [`generation`] | 运行期场景生成、测试实体与压测工作负载 |
//!
//! 本模块重导出常用机制接口；场景专属进场参数与核验由 [`crate::content`] 管理。
//! 本层依赖 `render` 与 `common`。

mod assets;
mod editing;
mod generation;
mod host;
mod interaction;

pub use assets::{
    apply_gap_mode, apply_residency_settings, collect_gap_census, collect_mesh_residency_rows,
    collect_resident_instances, launch_gltf_scene, AshAssetEventPlugin, AshGltfStreamPlugin,
    AshLedgerPlugin, AshReadinessPlugin, AshResidencyPlugin, AssetInvalidations, AssetReadiness,
    AssetRetirements, DrawListVerify, GapSnapshot, GltfStreamConfig, GltfStreamManager,
    ImageMipDemand, InstanceLedger, InstanceRow, LodDemand, LodGroups, ManagedSceneRoot,
    MipStreamingStats, ResidencySet, ResidencySettings, ResidencySettingsUpdate, ResidencyStats,
    SceneLoaderMode, SceneResetEpoch, StreamingLoadProgress, UploadBudgetSettings,
};
pub use assets::{material_texture_handles, material_texture_slots, update_ledger};
pub use editing::{
    apply_transform_edit, load_image_slot, load_mesh_rebind, load_world_scene_with_mode,
    mutate_asset, reload_asset_path, replace_handles, resolve_primitive_source,
    spawn_primitive_clone, spawn_with_loaded_mesh, unload_world_scenes, AssetOpError, MutateAsset,
    TransformEdit, TransformEditError, TransformEditQueue, UnloadWorldSummary,
};
pub use editing::SceneLightKind;
pub use editing::{
    add_scene_tree_cache, apply_transform_edits, euler_deg_yxz, primitive_parts, EntityRow,
    HandleSwapReadback, ObjectOpError, SceneTreeCache, SceneTreeFilter, SceneTreeIndex,
    SceneTreeNode, TextureThumbData, TextureThumbOutcome, TextureThumbnailCache, TREE_MAX_DEPTH,
};
pub use generation::{
    chunk_census, despawn_chunk, generate_chunks, generate_instances, spawn_lod_ladder,
    spawn_test_shape, AshWorkloadPlugin, ChunkGenParams, SceneChunk, SceneGenParams, TestShape,
    TestShapeParams, WorkloadSettings,
};
pub use host::{
    AshCameraAspectPlugin, AshCameraGuardPlugin, AshMaterialHookPlugin, AshVisibilityExemptPlugin,
};
pub use interaction::{
    apply_camera_command, apply_orbit_command, read_camera_orbit, CameraCommandError,
    CameraOrbitCommand,
};
pub use interaction::{
    apply_sun_rotation, clamp_elevation, execute_scene_pick, focus_camera_on_selection,
    sun_rotation, AshCameraControlPlugin, AshLightControlPlugin, AxisGizmoSettings,
    CameraControlMode,
    CameraFocusRequest, CameraInputArbiter, CameraMotionSettings, CameraOrbit, LastScenePick,
    PendingScenePick, PickClickSettings, PointerCapture, PointerCaptureSet, RemoteMouseFeed,
    ScenePickOutcome, ScenePickRequest, SelectedEntity, SelectionSource, SunOrbit,
    VirtualCursorSet, VirtualCursorSettings, VirtualCursorState, VirtualCursorVisualKey,
    BOOST_MULTIPLIER_RANGE, CLICK_DRAG_THRESHOLD_RANGE, INSPECT_SPEED_FACTOR_RANGE,
    LOCAL_HOLD_SECS_RANGE, LOOK_SENSITIVITY_RANGE, MAX_DT_RANGE, ROAM_SPEED_RANGE,
    ROAM_WHEEL_STEP_RANGE, SLOW_MULTIPLIER_RANGE, SMOOTHING_RANGE, VIRTUAL_CURSOR_SCALE_RANGE,
    VIRTUAL_CURSOR_TIMEOUT_RANGE, ZOOM_STEP_RANGE,
};
