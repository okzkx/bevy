//! Vulkan 渲染层，分六个目录。底下三层依赖只朝下：`core` ← `resident` ← `passes`；
//! `frame` 在最上面把各 pass 串成一帧；`stats` 只做读数，谁都可以写它；
//! `registry` 是布局契约登记表。
//!
//! | 目录 | 内容 |
//! |---|---|
//! | `core` | `device`：context、swapchain、内存与 buffer、诊断回读、队列传输与 timeline ticket；`target`：颜色/深度附件；`binding`：set 布局声明、shader ABI 表、管线布局配方；`pipeline`：图形/compute/全屏管线骨架；`record`：绑定、屏障、dispatch、全屏 pass 的录制助手 |
//! | `resident` | 常驻 GPU 数据：mesh 大池、贴图缓存、bindless 描述符表、每帧 UBO、实例表、光源表 |
//! | `passes` | 渲染功能自治包（`<Feature>Stage`/`<Feature>Gpu` + `<feature>_port` 控制面）：visibility、gbuffer、shadow、lighting、transparent、post、sky、ibl、ssao、reflection、gi、ray_tracing、overlay |
//! | `frame` | 帧槽与同步、整帧录制编排、统一设置注册、帧率同步设置、着色调试模式 |
//! | `stats` | GPU 计时、帧样本账、管线逐段追踪（`Prepared`/`SegmentOutcome`）、监控历史、egui pass 计时 |
//! | `registry` | 布局契约登记表：全部管线/set 声明清单与契约测试 |
//!
//! 门面契约：上层（`driver` / `overlay` / `remote` / `scene`）只消费本门面重出口的类型与
//! `<feature>_port` 控制面模块；`render` 内部子模块一律按直接子路径相互引用，禁止回环走本文件。

mod core;
mod frame;
mod passes;
mod registry;
mod resident;
mod stats;

// ---- core：设备根、内存、传输、资产格式与错误 ----
pub use self::core::asset::image_spec::{image_spec, ImageSpec};
pub(crate) use self::core::asset::image_spec::full_mip_chain;
pub use self::core::asset::mesh_convert::{convert_mesh, ConvertedMesh};
pub use self::core::binding::set_layout::{DescSet, SetLayouts};
pub use self::core::binding::shader_dependency_graph::ShaderDependencyGraph;
pub use self::core::binding::shader_overrides::{RuntimeShader, ShaderOverrides};
pub use self::core::device::buffer::{take_buffer_alloc_summary, BufferHandle, GpuBuffer};
pub use self::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
pub use self::core::device::sampler::sampler_key;
pub use self::core::device::swapchain::Swapchain;
pub use self::core::device::transfer::Uploader;
pub(crate) use self::core::device::transfer as transfer_abi;
pub use self::core::port_error::PortError;

// ---- resident：常驻资产池与表 ----
pub use resident::assets::gpu_image::GpuImage;
pub use resident::assets::image_cache::{ImageCache, ImageMipInfo};
pub use resident::assets::mesh_pool::{MeshPool, MeshSlot, PoolRange};
pub use resident::tables::bindless_texture_table::{BindlessTextureTable, TABLE_CAPACITY};
pub(crate) use resident::tables::bindless_texture_table::SlotBinding;
pub use resident::tables::frame_uniform_table::{
    pack_frame_uniforms, FrameUniformTable, FrameUniformsData, PLACEHOLDER_DIR_TO_LIGHT,
};
pub(crate) use resident::tables::instance_table as instance_abi;
pub use resident::tables::instance_table::{
    conservative_world_aabb, material_is_transparent, InstanceTable, VisibilityRingOps,
    MAX_LOD_LEVELS,
};
pub use resident::tables::light_record::{
    LightRecord, SpotLightDesc, LIGHT_FLAG_SHADOW, LIGHT_TYPE_POINT, LIGHT_TYPE_SPOT,
};
pub use resident::tables::ring_census_port;

// ---- frame / stats / registry：帧编排与只读追踪 ----
pub use frame::feature_settings::register_feature_settings;
pub use frame::frame_pool::{FramePool, UploadWait};
pub use frame::frame_sync_settings::FrameSyncSettings;
pub use frame::render_features::{GiFeatureDraw, RenderFeatures, SsaoFeatureDraw};
pub use frame::render_mode::RenderMode;
pub use frame::scene_resources::SceneResources;
pub use stats::egui_pass_timing::EguiPassTiming;
pub use stats::frame_trace::{FrameTrace, SegmentId, TraceState};
pub use stats::gpu_timer::{GpuFrameTimings, GpuTimer};
pub(crate) use stats::monitor_history::MonitorHistory;
pub use stats::perf_ledger::{FrameSample, PerfLedger};
pub use stats::prepared::{Prepared, SegmentOutcome};
pub use stats::shader_reload_state::{
    ShaderReloadMode, ShaderReloadRecord, ShaderReloadRequest, ShaderReloadState,
    ShaderReloadTrigger,
};
pub(crate) use registry::{ALL_PIPELINES, ALL_SETS};

// ---- passes::visibility（剔除 / Hi-Z / 遮挡 / LOD / indirect）----
pub use passes::visibility::{
    port as visibility_port, CullDiagnostics, CullSettings, IndirectStats, LodDiagnostics,
    LodSettings, OcclusionDiagnostics, OcclusionFallback, OcclusionSettings, SlotVisibilityDiag,
    VisibilityGpu, VisibilityStage,
};
pub(crate) use passes::visibility as visibility_prep;

// ---- passes::gbuffer / shadow / lighting / transparent ----
pub use passes::gbuffer::{GBufferGpu, GBufferStage};
pub use passes::shadow::{
    port as shadow_port, ShadowBackend, ShadowDebugMode, ShadowFrameDraw, ShadowGpu, ShadowQuality,
    ShadowSettings, ShadowStage, ShadowUiSnapshot, SHADOW_PARAM_RANGES,
};
pub(crate) use passes::shadow as shadow_prep;
pub use passes::lighting::cluster::{ClusterBuildDraw, ClusterFrameDraw, LightClusterTable};
pub use passes::lighting::{port as lighting_port, LightingGpu, LightingStage};
pub use passes::transparent::{
    port as transparent_port, TransparentFrame, TransparentGpu, TransparentStage,
};

// ---- passes::sky / ibl ----
pub use passes::sky::{port as sky_port, SkySettings, SKY_PARAM_RANGES};
pub use passes::ibl::{
    port as ibl_port, IblBakeInput, IblGpu, IblSettings, IblStage, IBL_MODE_PROBE16,
    IBL_MODE_SH_L2, IBL_PARAM_RANGES,
};
pub(crate) use passes::ibl::IblBakePlan;

// ---- passes::ssao / reflection / ray_tracing / gi ----
pub use passes::ssao::{
    port as ssao_port, SsaoFrameDraw, SsaoGpu, SsaoPrepareInput, SsaoSettings, SsaoStage,
    SSAO_PARAM_RANGES,
};
pub use passes::reflection::{
    port as reflection_port, ReflectionFrameDraw, ReflectionGpu, ReflectionPrepareInput,
    ReflectionSettings, ReflectionStage, SSR_PARAM_RANGES,
};
pub(crate) use passes::reflection::{ReflectionPrepared, ReflectionSubmitted};
pub use passes::ray_tracing::{
    port as ray_tracing_port, RayScene, RayTracingFrameDraw, RayTracingGpu, RayTracingPrepareInput,
    RayTracingPrepared, RayTracingSettings, RayTracingStage, TlasDirtyHint,
};
pub use passes::gi::{
    gi_port, GiEmissiveIncrement, GiFrameState, GiGpu, GiPrepareContext, GiQuality, GiSettings,
    GiStage, GiUiSnapshot, GI_PARAM_RANGES,
};
pub(crate) use passes::gi::{GiFrameDraw, GiPreparedFrame};

// ---- passes::post / overlay ----
pub use passes::post::{
    config as post_config, port as post_port, AutoWbState, BloomSettings, ColorGradingSettings,
    ColorScopeReader, ColorScopeSettings, ExposureSettings, PostGpu, PostPrepareInput,
    PostPrepared, PostStage, SmaaSettings, TodGradeState, POST_PARAM_RANGES,
};
pub use passes::debug_draw::{
    compute_outline_scissor, estimate_emissive_power, filter_emissive_by_power, light_tint_srgb,
    orthonormal_basis, port as debug_draw_port, project_world_to_logical,
    resolve_directional_anchor, DebugDrawGpu, DebugDrawStage, DebugLineBuilder, DebugLineDraw,
    DebugLineVertex, DirectionalGizmoDesc, EmissiveAreaLight, LightBadgeHitTarget, LightGizmoKind,
    LightGizmoMarker, LightGizmoMarkerList, LightGizmoScreenHits, LightGizmoSettings,
    LightGizmoStats, OutlineFrameDraw, OutlinePrimitiveDraw, OutlineSettings, OutlineStats,
    DEBUG_LINE_VERTEX_CAPACITY, OUTLINE_OCCLUDED_ALPHA_RANGE, OUTLINE_WIDTH_RANGE,
};
pub use passes::overlay::{OverlayGpu, UiDraw, UiDrawCall, UiPaint};
pub(crate) use passes::overlay::UiVertex;
