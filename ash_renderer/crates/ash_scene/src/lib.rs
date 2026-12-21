//! ECS 侧取数：从 bevy 的资产容器与 World 里取渲染要用的数，全部系统不碰
//! Vulkan 符号。分机制/业务两侧：
//!
//! | 子模块 | 职责 |
//! |---|---|
//! | `mechanism` | 机制侧：账本与资产驻留、宿主补位、输入交互、对象/资产编辑、场景生成——换任何场景内容都不变 |
//! | `content` | 业务侧：场景内容参数（进场/取景/灯光）+ 随内容走的一次性核验 |
//!
//! 门面收窄：对外 `pub` 入口收拢为 3 个按职责分组的场景组合插件（供 `main.rs` 装配）；
//! 其余跨层共享的资源/设置/命令/读数全部 `pub`，杜绝不可命名返回类型泄漏到公共 API。

mod content;
mod mechanism;
mod plugins;

// —— 对外 `pub` 组合插件入口（3 组，供 bin 目标 main.rs 装配）——
pub use plugins::{SceneAssetStreamingPlugin, SceneHostEntryPlugin, SceneInteractionPlugin};

// —— crate 内部跨层共享出口（`pub`）——
// content
pub use content::{default_light_rotation, OUTDOOR_SUN};

// mechanism/assets
pub use mechanism::{
    apply_gap_mode, apply_residency_settings, collect_gap_census, collect_mesh_residency_rows,
    collect_resident_instances, material_texture_handles, AssetInvalidations, AssetReadiness,
    AssetRetirements, DrawListVerify, GapSnapshot, GltfStreamConfig, GltfStreamManager,
    ImageMipDemand, InstanceLedger, InstanceRow, LodDemand, LodGroups, ManagedSceneRoot,
    MipStreamingStats, ResidencySet, ResidencySettings, ResidencySettingsUpdate, ResidencyStats,
    SceneLoaderMode, SceneResetEpoch, StreamingLoadProgress, UploadBudgetSettings,
};

// mechanism/editing
pub use mechanism::SceneLightKind;
pub use mechanism::{
    apply_transform_edit, apply_transform_edits, load_image_slot, load_mesh_rebind,
    load_world_scene_with_mode, mutate_asset, reload_asset_path, replace_handles,
    resolve_primitive_source, spawn_primitive_clone, spawn_with_loaded_mesh, unload_world_scenes,
    AssetOpError, EntityRow, HandleSwapReadback, MutateAsset, ObjectOpError, SceneTreeCache,
    SceneTreeFilter, SceneTreeIndex, SceneTreeNode, TextureThumbData, TextureThumbOutcome,
    TextureThumbnailCache, TransformEdit, TransformEditError, TransformEditQueue,
    UnloadWorldSummary, TREE_MAX_DEPTH,
};

// mechanism/generation
pub use mechanism::{
    chunk_census, despawn_chunk, generate_chunks, generate_instances, spawn_lod_ladder,
    spawn_test_shape, ChunkGenParams, SceneChunk, SceneGenParams, TestShape, TestShapeParams,
    WorkloadSettings,
};

// mechanism/interaction
pub use mechanism::{
    apply_camera_command, apply_sun_rotation, clamp_elevation, execute_scene_pick,
    focus_camera_on_selection, read_camera_orbit, sun_rotation, AxisGizmoSettings,
    CameraCommandError,
    CameraControlMode, CameraFocusRequest, CameraInputArbiter, CameraMotionSettings, CameraOrbit,
    CameraOrbitCommand, LastScenePick, PendingScenePick, PickClickSettings, PointerCapture,
    PointerCaptureSet, RemoteMouseFeed, ScenePickOutcome, ScenePickRequest, SelectedEntity,
    SelectionSource, SunOrbit, VirtualCursorSet, VirtualCursorSettings, VirtualCursorState,
    VirtualCursorVisualKey, BOOST_MULTIPLIER_RANGE, CLICK_DRAG_THRESHOLD_RANGE,
    INSPECT_SPEED_FACTOR_RANGE, LOCAL_HOLD_SECS_RANGE, LOOK_SENSITIVITY_RANGE, MAX_DT_RANGE,
    ROAM_SPEED_RANGE, ROAM_WHEEL_STEP_RANGE, SLOW_MULTIPLIER_RANGE, SMOOTHING_RANGE,
    VIRTUAL_CURSOR_SCALE_RANGE, VIRTUAL_CURSOR_TIMEOUT_RANGE, ZOOM_STEP_RANGE,
};
