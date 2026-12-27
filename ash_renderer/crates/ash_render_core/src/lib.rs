//! 渲染底座包（`ash_render_core`）：提供 Vulkan 设备与同步底座、常驻几何/贴图/实例/光源表、
//! 跨通道共享布局与纯数据契约、统一外部着色器库与热重载依赖图、性能观测统计，以及
//! 特性与扩展共用的独立通道标准范式（`feature_pass`）。

pub mod core;
pub mod error;
pub mod feature_pass;
pub mod resident;
pub mod stats;

pub use self::error::{Result, VulkanError};
pub use ash_shader_compiler::HostLayoutGate;

/// 常驻表自声明的描述符集布局切片（供顶层 `registry` 编译期扁平汇总）。
pub const SET_LAYOUTS: &[&self::core::binding::set_layout::SetLayoutDesc] =
    self::resident::tables::SET_LAYOUTS;

/// 常驻表与全帧 UBO 自声明的跨端布局守卫切片（供顶层 `registry` 编译期扁平汇总）。
pub const LAYOUT_GATES: &[HostLayoutGate] = self::resident::tables::layout_gates::LAYOUT_GATES;

// ==== 顶层稳定门面出口（供上层 scene / overlay / remote / driver 按包名直取） ====
pub use self::core::asset::image_spec as image_abi;
pub use self::core::asset::image_spec::{image_spec, ImageSpec};
pub use self::core::asset::mesh_convert::{convert_mesh, ConvertedMesh};
pub use self::core::binding::set_layout::{DescSet, SetLayouts};
pub use self::core::binding::shader_dependency_graph::ShaderDependencyGraph;
pub use self::core::binding::shader_library::{RuntimeShader, ShaderLibrary};
pub use self::core::contracts::exposure::{
    ExposureSettings, DEFAULT_INDOOR_EXPOSURE_KEY, DEFAULT_OUTDOOR_DIAGONAL_M,
    DEFAULT_OUTDOOR_EXPOSURE_KEY,
};
pub use self::core::contracts::light_gizmo_markers::{
    project_world_to_logical, LightBadgeHitTarget, LightGizmoKind, LightGizmoMarker,
    LightGizmoMarkerList, LightGizmoScreenHits,
};
pub use self::core::contracts::lod::{decode_lod_gap_bits, lod_raw_level, LodSettings};
pub use self::core::contracts::scene_bridge::{
    GpuRayPickHit, GpuRayPickHook, GpuRayPickOutcome, LayoutContractRegistry, LocalLightLookupHook,
    ProbeGBufferTargets,
};
pub use self::core::device::buffer::{take_buffer_alloc_summary, BufferHandle, GpuBuffer};
pub use self::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
pub use self::core::device::sampler as sampler_abi;
pub use self::core::device::swapchain::Swapchain;
pub use self::core::device::transfer as transfer_abi;
pub use self::core::device::transfer::Uploader;
pub use self::core::frame_pool::{FramePool, UploadWait};
pub use self::core::math::frustum::{aabb_screen_rect, aabb_visible, frustum_planes};
pub use self::core::pipeline::pipeline_reloader::PipelineReloader;
pub use self::core::pipeline::render_pack_lifecycle::{
    RenderPackLifecycle, RenderPackTier, ResizeContext,
};
pub use self::core::port_error::PortError;

pub use self::resident::assets::gpu_image::GpuImage;
pub use self::resident::assets::image_cache::{ImageCache, ImageMipInfo};
pub use self::resident::assets::mesh_pool::{MeshPool, MeshSlot, PoolRange};
pub use self::resident::render_mode::RenderMode;
pub use self::resident::tables::bindless_texture_table::{
    BindlessTextureTable, SlotBinding, TABLE_CAPACITY,
};
pub use self::resident::tables::frame_uniform_table as frame_uniform_abi;
pub use self::resident::tables::frame_uniform_table::{FrameUniformTable, FrameUniformsData};
pub use self::resident::tables::instance_table as instance_abi;
pub use self::resident::tables::instance_table::{
    InstanceTable, VisibilityRingOps, MAX_LOD_LEVELS,
};
pub use self::resident::tables::light_record::{
    LightRecord, SpotLightDesc, LIGHT_FLAG_SHADOW, LIGHT_TYPE_POINT, LIGHT_TYPE_SPOT,
};
pub use self::resident::tables::ring_census_port;

pub use self::feature_pass::{
    ExtensionBlackboardValue, FeatureBlackboardOutputs, FeatureCreateCtx, FeatureHostError,
    FeaturePrepareCtx, FeaturePrepareOutcome, FeatureResizeCtx, FeatureSummary, FeatureTier,
    FrameBlackboard, FrameBlackboardInit, FrameCameraInfo, FrameCoreSets, FrameCoreTargets,
    FrameSceneInfo, FrameSunInfo, FrameTimingInfo, PassExecuteCtx, QueuedPass, RenderFeature,
    RenderFeatureHost, RenderPass, RenderPassEvent, RenderPassQueue,
};

pub use self::stats::egui_pass_timing::EguiPassTiming;
pub use self::stats::frame_stages::{
    FrameStageSpec, StageControl, StageDetailPage, StageGroup, StageToggle, FRAME_STAGES,
};
pub use self::stats::frame_trace::{FeaturePassTrace, FrameTrace, SegmentId, TraceState};
pub use self::stats::gpu_timer::{GpuFrameTimings, GpuTimer};
pub use self::stats::monitor_history::MonitorHistory;
pub use self::stats::perf_ledger::{FrameSample, PerfLedger};
pub use self::stats::prepared::{Prepared, SegmentOutcome};
pub use self::stats::shader_reload_state::{
    ShaderReloadMode, ShaderReloadRecord, ShaderReloadRequest, ShaderReloadState,
    ShaderReloadTrigger,
};
