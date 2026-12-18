//! Vulkan 渲染层门面（本体已拆分为 4 个工作区子包：`ash_render_core`、`ash_render_skeleton`、
//! `ash_render_skin`、`ash_render_effects`，本文件保持顶层聚合出口与 `registry` 契约总表）。

mod registry;

// ==== 层 1 · 骨架核心：Vulkan 底座与常驻数据 ====
pub(crate) use ash_render_core::core::asset::image_spec as image_abi;
pub use ash_render_core::core::asset::image_spec::{image_spec, ImageSpec};
pub use ash_render_core::core::asset::mesh_convert::{convert_mesh, ConvertedMesh};
pub use ash_render_core::core::binding::set_layout::{DescSet, SetLayouts};
pub use ash_render_core::core::binding::shader_dependency_graph::ShaderDependencyGraph;
pub use ash_render_core::core::binding::shader_library::{RuntimeShader, ShaderLibrary};
pub use ash_render_core::core::contracts::light_gizmo_markers::project_world_to_logical;
pub use ash_render_core::core::contracts::scene_bridge::{
    GpuRayPickHit, GpuRayPickHook, GpuRayPickOutcome, LayoutContractRegistry, LocalLightLookupHook,
    ProbeGBufferTargets,
};
pub use ash_render_core::core::device::buffer::{BufferHandle, GpuBuffer};
pub use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
pub(crate) use ash_render_core::core::device::sampler as sampler_abi;
pub use ash_render_core::core::device::swapchain::Swapchain;
pub(crate) use ash_render_core::core::device::transfer as transfer_abi;
pub use ash_render_core::core::device::transfer::Uploader;
pub use ash_render_core::core::frame_pool::{FramePool, UploadWait};
pub use ash_render_core::core::math::frustum::{aabb_visible, decode_lod_gap_bits, frustum_planes};
pub(crate) use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
pub use ash_render_core::core::pipeline::render_pack_lifecycle::{
    RenderPackLifecycle, RenderPackTier, ResizeContext,
};
pub use ash_render_core::core::port_error::PortError;

pub use ash_render_core::resident::assets::gpu_image::GpuImage;
pub use ash_render_core::resident::assets::image_cache::{ImageCache, ImageMipInfo};
pub use ash_render_core::resident::assets::mesh_pool::{MeshPool, MeshSlot, PoolRange};
pub use ash_render_core::resident::render_mode::RenderMode;
pub(crate) use ash_render_core::resident::tables::bindless_texture_table::SlotBinding;
pub use ash_render_core::resident::tables::bindless_texture_table::{
    BindlessTextureTable, TABLE_CAPACITY,
};
pub(crate) use ash_render_core::resident::tables::frame_uniform_table as frame_uniform_abi;
pub use ash_render_core::resident::tables::frame_uniform_table::{
    FrameUniformTable, FrameUniformsData,
};
pub(crate) use ash_render_core::resident::tables::instance_table as instance_abi;
pub use ash_render_core::resident::tables::instance_table::{
    InstanceTable, VisibilityRingOps, MAX_LOD_LEVELS,
};
pub use ash_render_core::resident::tables::light_record::{
    LightRecord, SpotLightDesc, LIGHT_FLAG_SHADOW, LIGHT_TYPE_POINT, LIGHT_TYPE_SPOT,
};
pub use ash_render_core::resident::tables::ring_census_port;

// ==== 层 1 · 骨架核心：帧编排与基础主干通道 ====
pub use ash_render_skeleton::frame::core_render_packs::{
    CoreRenderPacks, CoreRenderPacksBorrow, CoreRenderPacksMut, CoreRenderStages,
    CORE_PACK_MANIFEST,
};
pub use ash_render_skeleton::frame::feature_settings::register_skeleton_settings;
pub use ash_render_skeleton::frame::frame_sync_settings::FrameSyncSettings;
pub use ash_render_skeleton::frame::record_frame::record_frame;
pub use ash_render_skeleton::frame::render_features::RenderFeatures;
pub use ash_render_skeleton::frame::scene_resources::SceneResources;
pub use ash_render_skin::{register_skin_settings, SkinStages};
pub(crate) use registry::{ALL_PIPELINES, ALL_SETS};

pub use ash_render_skeleton::gbuffer::GBufferGpu;
pub use ash_render_skeleton::lighting::cluster::{
    ClusterBuildDraw, ClusterFrameDraw, LightClusterTable,
};
pub use ash_render_skeleton::lighting::{port as lighting_port, LightingGpu};
pub use ash_render_skeleton::ray_tracing::{
    port as ray_tracing_port, RayScene, RayTracingFrameDraw, RayTracingGpu, RayTracingPrepareInput,
    RayTracingPrepared, RayTracingSettings, TlasDirtyHint,
};
pub use ash_render_skeleton::transparent::{
    port as transparent_port, TransparentFrame, TransparentGpu,
};
pub(crate) use ash_render_skeleton::visibility as visibility_prep;
pub use ash_render_skeleton::visibility::{
    port as visibility_port, CullDiagnostics, CullSettings, IndirectStats, LodDiagnostics,
    LodSettings, OcclusionDiagnostics, OcclusionFallback, OcclusionSettings, SlotVisibilityDiag,
    VisibilityGpu,
};

// ==== 层 2 · 皮肤：核心基础渲染通道（全部托管于 RenderFeatureHost） ====
pub use ash_render_skin::gi::{
    port as gi_port, GiQuality, GiSettings, GiUiSnapshot, GI_FEATURE_ID, GI_PARAM_RANGES,
};
pub use ash_render_skin::ibl::{
    port as ibl_port, IblSettings, IBL_FEATURE_ID, IBL_MODE_PROBE16, IBL_MODE_SH_L2,
    IBL_PARAM_RANGES,
};
pub use ash_render_skin::reflection::{
    port as reflection_port, ReflectionSettings, REFLECTION_FEATURE_ID, SSR_PARAM_RANGES,
};
pub use ash_render_skin::shadow::{
    port as shadow_port, ShadowBackend, ShadowDebugMode, ShadowQuality, ShadowSettings,
    ShadowUiSnapshot, SHADOW_FEATURE_ID, SHADOW_PARAM_RANGES,
};
pub use ash_render_skin::sky::{port as sky_port, SkySettings, SKY_PARAM_RANGES};
pub use ash_render_skin::ssao::{
    port as ssao_port, SsaoSettings, SSAO_FEATURE_ID, SSAO_PARAM_RANGES,
};
// post 逻辑跨骨架出口（Tonemap/SMAA）与皮肤润色（Bloom/曝光/校色），保留单一物理包出口
pub use ash_render_skeleton::post::{
    config as post_config, port as post_port, AutoWbState, BloomSettings, ColorGradingSettings,
    ColorScopeReader, ColorScopeSettings, ExposureSettings, PostGpu, PostPrepareInput,
    PostPrepared, SmaaSettings, TodGradeState, POST_PARAM_RANGES,
};

// ==== 公共范式 · 皮肤与衣物共用独立通道契约与统一托管器 ====
pub use ash_render_core::feature_pass::{
    ClothesBlackboardValue, FeatureCreateCtx, FeatureHostError, FeaturePrepareCtx,
    FeaturePrepareOutcome, FeatureResizeCtx, FeatureSummary, FeatureTier, FrameBlackboard,
    FrameBlackboardInit, FrameCameraInfo, FrameCoreSets, FrameCoreTargets, FrameSceneInfo,
    FrameSunInfo, FrameTimingInfo, PassExecuteCtx, QueuedPass, RenderFeature, RenderFeatureHost,
    RenderPass, RenderPassEvent, RenderPassQueue, SkinBlackboardOutputs,
};

// ==== 层 3 · 衣服：松耦合可拔插视觉效果层装配入口 ====
pub use ash_render_effects::{mount_clothes_features, register_clothes_settings};

// ==== 末段 · 开发调试与交互工具壳 ====
pub(crate) use ash_render_skeleton::debug_draw as debug_draw_prep;
pub use ash_render_skeleton::debug_draw::{
    port as debug_draw_port, DebugDrawGpu, LightBadgeHitTarget, LightGizmoKind, LightGizmoMarker,
    LightGizmoMarkerList, LightGizmoScreenHits, LightGizmoSettings, LightGizmoStats,
    OutlineSettings, OutlineStats,
};
pub(crate) use ash_render_skeleton::overlay::UiVertex;
pub use ash_render_skeleton::overlay::{OverlayGpu, UiDraw, UiDrawCall, UiPaint};

// ==== 横切 · 观测与性能统计 ====
pub use ash_render_core::core::device::buffer::take_buffer_alloc_summary;
pub use ash_render_core::stats::egui_pass_timing::EguiPassTiming;
pub use ash_render_core::stats::frame_stages::{
    FrameStageSpec, StageControl, StageDetailPage, StageGroup, StageToggle, FRAME_STAGES,
};
pub use ash_render_core::stats::frame_trace::{FeaturePassTrace, FrameTrace, SegmentId, TraceState};
pub use ash_render_core::stats::gpu_timer::{GpuFrameTimings, GpuTimer};
pub(crate) use ash_render_core::stats::monitor_history::MonitorHistory;
pub use ash_render_core::stats::perf_ledger::{FrameSample, PerfLedger};
pub use ash_render_core::stats::prepared::{Prepared, SegmentOutcome};
pub use ash_render_core::stats::shader_reload_state::{
    ShaderReloadMode, ShaderReloadRecord, ShaderReloadRequest, ShaderReloadState,
    ShaderReloadTrigger,
};
