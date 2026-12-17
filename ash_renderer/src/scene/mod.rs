//! ECS 侧取数：从 bevy 的资产容器与 World 里取渲染要用的数，全部系统不碰
//! Vulkan 符号。分机制/业务两侧：
//!
//! | 子模块 | 职责 |
//! |---|---|
//! | `mechanism` | 机制侧：账本与资产驻留、宿主补位、输入交互、对象/资产编辑、场景生成——换任何场景内容都不变 |
//! | `content` | 业务侧：场景内容参数（进场/取景/灯光）+ 随内容走的一次性核验 |
//!
//! 门面收窄（D8）：对外 `pub` 入口仅保留 12 个 `*Plugin`（供 `main.rs` 装配）；
//! 其余跨层共享的资源/设置/命令/读数全部 `pub(crate)`，杜绝不可命名返回类型泄漏到公共 API。

mod content;
mod mechanism;

// —— 对外 `pub` 插件入口（12 个，供 bin 目标 main.rs 装配）——
pub use content::SceneEntryPlugin;
pub use mechanism::{
    AshAssetEventPlugin, AshCameraAspectPlugin, AshCameraControlPlugin, AshCameraGuardPlugin,
    AshLedgerPlugin, AshLightControlPlugin, AshMaterialHookPlugin, AshReadinessPlugin,
    AshResidencyPlugin, AshVisibilityExemptPlugin, AshWorkloadPlugin,
};

// —— crate 内部跨层共享出口（`pub(crate)`）——
// content
pub(crate) use content::{default_light_rotation, OUTDOOR_SUN};

// mechanism/assets
pub(crate) use mechanism::{
    apply_gap_mode, apply_residency_settings, collect_gap_census, collect_mesh_residency_rows,
    collect_resident_instances, material_texture_handles, AssetInvalidations, AssetReadiness,
    AssetRetirements, DrawListVerify, GapSnapshot, GltfStreamConfig, ImageMipDemand,
    InstanceLedger, InstanceRow, LodDemand, LodGroups, MipStreamingStats, ResidencySet,
    ResidencySettings, ResidencySettingsUpdate, ResidencyStats, SceneLoaderMode,
    StreamingLoadProgress, UploadBudgetSettings,
};

// mechanism/editing
#[cfg(test)]
pub(crate) use mechanism::SceneLightKind;
pub(crate) use mechanism::{
    apply_transform_edit, apply_transform_edits, load_image_slot, load_mesh_rebind,
    load_world_scene_with_mode, mutate_asset, reload_asset_path, replace_handles,
    resolve_primitive_source, spawn_primitive_clone, spawn_with_loaded_mesh, AssetOpError,
    EntityRow, HandleSwapReadback, MutateAsset, ObjectOpError, SceneTreeIndex, SceneTreeNode,
    TransformEdit, TransformEditError, TransformEditQueue, TREE_MAX_DEPTH,
};

// mechanism/generation
pub(crate) use mechanism::{
    chunk_census, despawn_chunk, generate_chunks, generate_instances, spawn_lod_ladder,
    spawn_test_shape, ChunkGenParams, SceneChunk, SceneGenParams, TestShape, TestShapeParams,
    WorkloadSettings,
};

// mechanism/interaction
pub(crate) use mechanism::{
    apply_camera_command, apply_sun_rotation, clamp_elevation, execute_scene_pick,
    focus_camera_on_selection, read_camera_orbit, sun_rotation, CameraCommandError,
    CameraControlMode, CameraFocusRequest, CameraInputArbiter, CameraMotionSettings, CameraOrbit,
    CameraOrbitCommand, LastScenePick, PendingScenePick, PickClickSettings, PointerCapture,
    PointerCaptureSet, RemoteMouseFeed, ScenePickOutcome, ScenePickRequest, SelectedEntity,
    SelectionSource, SunOrbit, VirtualCursorSet, VirtualCursorSettings, VirtualCursorState,
    VirtualCursorVisualKey, BOOST_MULTIPLIER_RANGE, CLICK_DRAG_THRESHOLD_RANGE,
    INSPECT_SPEED_FACTOR_RANGE, LOCAL_HOLD_SECS_RANGE, LOOK_SENSITIVITY_RANGE, MAX_DT_RANGE,
    ROAM_SPEED_RANGE, ROAM_WHEEL_STEP_RANGE, SLOW_MULTIPLIER_RANGE, SMOOTHING_RANGE,
    VIRTUAL_CURSOR_SCALE_RANGE, VIRTUAL_CURSOR_TIMEOUT_RANGE, ZOOM_STEP_RANGE,
};
