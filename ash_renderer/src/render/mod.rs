//! Vulkan 渲染层：按「骨架核心 → 皮肤（核心基础渲染）→ 衣服（松耦合炫技效果）+ 末段调试工具壳」
//! 分层治理；底下三层依赖只朝下：`core` ← `resident` ← `passes`，`frame` 在最上面把各 pass
//! 串成一帧，`stats` 只做读数，`registry` 是布局与着色器契约登记表。
//!
//! | 目录 | 层级归属与内容 |
//! |---|---|
//! | `core` | **骨架底座**：`device`（context、swapchain、内存与 buffer、诊断回读、队列传输与 timeline ticket）、`target`（附件）、`binding`（布局/ABI/热重载覆盖）、`pipeline`、`record` |
//! | `resident` | **骨架常驻数据**：mesh 大池、贴图缓存与 Mip 信息、bindless 描述符表、每帧 UBO、实例表、光源表 |
//! | `passes` | **骨架主干**（`visibility`/`gbuffer`/`lighting`/`transparent`/`ray_tracing` 底座）+ **皮肤核心渲染**（`sky`/`ibl`/`shadow`/`gi`/`ssao`/`reflection`/`post`）+ **末段调试工具壳**（`debug_draw`/`overlay`）；各功能包统一暴露 `port` 控制面 |
//! | `frame` | **骨架帧编排**：帧槽与同步、整帧录制、统一设置注册、帧率同步设置、着色调试模式 |
//! | `registry` | **骨架契约**：全部管线与描述符集布局声明清单及跨端 ABI 契约测试 |
//! | `stats` | **横切观测**：GPU 计时、帧样本账、管线逐段追踪、监控历史、热重载与 egui 计时 |
//!
//! 门面契约：上层（`driver` / `overlay` / `remote` / `scene`）只消费本门面按层分组暴露的类型、
//! `<feature>_port` 控制面与 `*_abi` / `*_prep` 内部子模块；`render` 内部子模块一律按直接
//! 子路径相互引用，禁止回环走本文件。

mod core;
mod effects;
mod feature_pass;
mod frame;
mod passes;
mod registry;
mod resident;
mod stats;

// ==== 层 1 · 骨架核心：Vulkan 底座与常驻数据 ====
pub(crate) use self::core::asset::image_spec as image_abi;
pub use self::core::asset::image_spec::{image_spec, ImageSpec};
pub use self::core::asset::mesh_convert::{convert_mesh, ConvertedMesh};
pub use self::core::binding::set_layout::{DescSet, SetLayouts};
pub use self::core::binding::shader_dependency_graph::ShaderDependencyGraph;
pub use self::core::binding::shader_library::{RuntimeShader, ShaderLibrary};
pub use self::core::contracts::light_gizmo_markers::project_world_to_logical;
pub use self::core::contracts::scene_bridge::{
    GpuRayPickHit, GpuRayPickHook, GpuRayPickOutcome, LayoutContractRegistry, LocalLightLookupHook,
    ProbeGBufferTargets,
};
pub use self::core::device::buffer::{BufferHandle, GpuBuffer};
pub use self::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
pub(crate) use self::core::device::sampler as sampler_abi;
pub use self::core::device::swapchain::Swapchain;
pub(crate) use self::core::device::transfer as transfer_abi;
pub use self::core::device::transfer::Uploader;
pub use self::core::frame_pool::{FramePool, UploadWait};
pub use self::core::math::frustum::{aabb_visible, decode_lod_gap_bits, frustum_planes};
pub(crate) use self::core::pipeline::pipeline_reloader::PipelineReloader;
pub use self::core::pipeline::render_pack_lifecycle::{
    RenderPackLifecycle, RenderPackTier, ResizeContext,
};
pub use self::core::port_error::PortError;

pub use resident::assets::gpu_image::GpuImage;
pub use resident::assets::image_cache::{ImageCache, ImageMipInfo};
pub use resident::assets::mesh_pool::{MeshPool, MeshSlot, PoolRange};
pub(crate) use resident::tables::bindless_texture_table::SlotBinding;
pub use resident::tables::bindless_texture_table::{BindlessTextureTable, TABLE_CAPACITY};
pub(crate) use resident::tables::frame_uniform_table as frame_uniform_abi;
pub use resident::tables::frame_uniform_table::{FrameUniformTable, FrameUniformsData};
pub(crate) use resident::tables::instance_table as instance_abi;
pub use resident::tables::instance_table::{InstanceTable, VisibilityRingOps, MAX_LOD_LEVELS};
pub use resident::tables::light_record::{
    LightRecord, SpotLightDesc, LIGHT_FLAG_SHADOW, LIGHT_TYPE_POINT, LIGHT_TYPE_SPOT,
};
pub use resident::tables::ring_census_port;

// ==== 层 1 · 骨架核心：帧编排与基础主干通道 ====
pub use frame::core_render_packs::{
    CoreRenderPacks, CoreRenderPacksBorrow, CoreRenderPacksMut, CORE_PACK_MANIFEST,
};
pub use frame::feature_settings::register_skeleton_settings;
pub use frame::frame_sync_settings::FrameSyncSettings;
pub use passes::skin_settings::register_skin_settings;
pub use frame::record_frame::record_frame;
pub use frame::render_features::RenderFeatures;
pub use resident::render_mode::RenderMode;
pub use frame::scene_resources::SceneResources;
pub(crate) use registry::{ALL_PIPELINES, ALL_SETS};

pub use passes::gbuffer::GBufferGpu;
pub use passes::lighting::cluster::{ClusterBuildDraw, ClusterFrameDraw, LightClusterTable};
pub use passes::lighting::{port as lighting_port, LightingGpu};
pub use passes::ray_tracing::{
    port as ray_tracing_port, RayScene, RayTracingFrameDraw, RayTracingGpu, RayTracingPrepareInput,
    RayTracingPrepared, RayTracingSettings, TlasDirtyHint,
};
pub use passes::transparent::{port as transparent_port, TransparentFrame, TransparentGpu};
pub(crate) use passes::visibility as visibility_prep;
pub use passes::visibility::{
    port as visibility_port, CullDiagnostics, CullSettings, IndirectStats, LodDiagnostics,
    LodSettings, OcclusionDiagnostics, OcclusionFallback, OcclusionSettings, SlotVisibilityDiag,
    VisibilityGpu,
};

// ==== 层 2 · 皮肤：核心基础渲染通道（全部托管于 RenderFeatureHost） ====
pub use passes::gi::{
    port as gi_port, GiQuality, GiSettings, GiUiSnapshot, GI_FEATURE_ID, GI_PARAM_RANGES,
};
pub use passes::ibl::{
    port as ibl_port, IblSettings, IBL_FEATURE_ID, IBL_MODE_PROBE16, IBL_MODE_SH_L2,
    IBL_PARAM_RANGES,
};
pub use passes::reflection::{
    port as reflection_port, ReflectionSettings, REFLECTION_FEATURE_ID, SSR_PARAM_RANGES,
};
pub use passes::shadow::{
    port as shadow_port, ShadowBackend, ShadowDebugMode, ShadowQuality, ShadowSettings,
    ShadowUiSnapshot, SHADOW_FEATURE_ID, SHADOW_PARAM_RANGES,
};
pub use passes::sky::{port as sky_port, SkySettings, SKY_PARAM_RANGES};
pub use passes::ssao::{port as ssao_port, SsaoSettings, SSAO_FEATURE_ID, SSAO_PARAM_RANGES};
// post 逻辑跨骨架出口（Tonemap/SMAA）与皮肤润色（Bloom/曝光/校色），保留单一物理包出口
pub use passes::post::{
    config as post_config, port as post_port, AutoWbState, BloomSettings, ColorGradingSettings,
    ColorScopeReader, ColorScopeSettings, ExposureSettings, PostGpu, PostPrepareInput,
    PostPrepared, SmaaSettings, TodGradeState, POST_PARAM_RANGES,
};

// ==== 公共范式 · 皮肤与衣物共用独立通道契约与统一托管器 ====
pub use feature_pass::{
    ClothesBlackboardValue, FeatureCreateCtx, FeatureHostError, FeaturePrepareCtx,
    FeaturePrepareOutcome, FeatureResizeCtx, FeatureSummary, FeatureTier, FrameBlackboard,
    FrameBlackboardInit, FrameCameraInfo, FrameCoreSets, FrameCoreTargets, FrameSceneInfo,
    FrameSunInfo, FrameTimingInfo, PassExecuteCtx, QueuedPass, RenderFeature, RenderFeatureHost,
    RenderPass, RenderPassEvent, RenderPassQueue, SkinBlackboardOutputs,
};

// ==== 层 3 · 衣服：松耦合可拔插视觉效果层装配入口 ====
pub use effects::{mount_clothes_features, register_clothes_settings};

// ==== 末段 · 开发调试与交互工具壳 ====
pub(crate) use passes::debug_draw as debug_draw_prep;
pub use passes::debug_draw::{
    port as debug_draw_port, DebugDrawGpu, LightBadgeHitTarget, LightGizmoKind, LightGizmoMarker,
    LightGizmoMarkerList, LightGizmoScreenHits, LightGizmoSettings, LightGizmoStats,
    OutlineSettings, OutlineStats,
};
pub(crate) use passes::overlay::UiVertex;
pub use passes::overlay::{OverlayGpu, UiDraw, UiDrawCall, UiPaint};

// ==== 横切 · 观测与性能统计 ====
pub use self::core::device::buffer::take_buffer_alloc_summary;
pub use stats::egui_pass_timing::EguiPassTiming;
pub use stats::frame_stages::{
    FrameStageSpec, StageControl, StageDetailPage, StageGroup, StageToggle, FRAME_STAGES,
};
pub use stats::frame_trace::{FeaturePassTrace, FrameTrace, SegmentId, TraceState};
pub use stats::gpu_timer::{GpuFrameTimings, GpuTimer};
pub(crate) use stats::monitor_history::MonitorHistory;
pub use stats::perf_ledger::{FrameSample, PerfLedger};
pub use stats::prepared::{Prepared, SegmentOutcome};
pub use stats::shader_reload_state::{
    ShaderReloadMode, ShaderReloadRecord, ShaderReloadRequest, ShaderReloadState,
    ShaderReloadTrigger,
};
