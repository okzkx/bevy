//! Vulkan 渲染层，分六个目录。底下三层依赖只朝下：`core` ← `resident` ← `passes`；
//! `frame` 在最上面把各 pass 串成一帧；`stats` 只做读数，谁都可以写它；
//! `registry` 是布局契约登记表。
//!
//! | 目录 | 内容 |
//! |---|---|
//! | `core` | `device`：context、swapchain、内存与 buffer、诊断回读、队列传输与 timeline ticket；`target`：颜色/深度附件；`binding`：set 布局声明、shader ABI 表、管线布局配方；`pipeline`：图形/compute/全屏管线骨架；`record`：绑定、屏障、dispatch、全屏 pass 的录制助手 |
//! | `resident` | 常驻 GPU 数据：mesh 大池、贴图缓存、bindless 描述符表、每帧 UBO、实例表、光源表 |
//! | `passes` | 渲染功能，一个功能一个自治包（`<Feature>Stage`/`<Feature>Gpu` + `port/` 控制面）：visibility、gbuffer、shadow、lighting、transparent、post、sky、ibl、ssao、reflection、gi、ray_tracing、overlay |
//! | `frame` | 帧槽与同步、整帧录制编排、统一设置注册、帧率同步设置、着色调试模式 |
//! | `stats` | GPU 计时、帧样本账、管线逐段追踪（`Prepared`/`SegmentOutcome`）、监控历史、egui pass 计时 |
//! | `registry` | 布局契约登记表：全部管线/set 声明清单与契约测试 |
//!
//! 生命周期分四级：进程级（随进程活）、resize 级（随窗口尺寸重建）、资产级（随资产增删）、
//! 帧级（按帧槽轮转）；各类型属于哪一级写在它自己的文档里。
//!
//! `registry` 登记全部管线/set 声明，要引用 `passes` 与 `resident`，所以放在本层
//! 根上而不是 `core`；布局契约测试跟着它。
//!
//! 拆分点：同步对象不挂任何一张 swapchain image 上——重建 swapchain 时原地不动；
//! 上层（driver 的帧编排、overlay、remote）只消费本层门面重出口的类型，不进子模块
//! 内部；本层不依赖 common 以外的任何顶层模块。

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
pub(crate) use self::core::asset::mesh_convert::VERTEX_STRIDE;
pub use self::core::binding::set_layout::{DescSet, SetLayouts};
pub use self::core::device::buffer::{
    take_buffer_alloc_summary, BufferHandle, BufferRole, GpuBuffer, HostRead,
};
pub use self::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
pub(crate) use self::core::device::one_shot_readback::readback_buffer;
pub use self::core::device::sampler::sampler_key;
pub use self::core::device::swapchain::{PresentTarget, Swapchain, SWAPCHAIN_COLOR_FORMAT};
pub use self::core::device::transfer::{StagingCopy, StagingImageCopy, UploadBatch, Uploader};
pub(crate) use self::core::device::transfer::{block_bytes, level_bytes, Ticket};
pub use self::core::port_error::PortError;
pub use self::core::target::color::HDR_FORMAT;
pub use self::core::target::depth::DEPTH_FORMAT;

// ---- resident：常驻资产池与表 ----
pub use resident::assets::gpu_image::GpuImage;
pub use resident::assets::image_cache::ImageCache;
pub use resident::assets::mesh_pool::{MeshPool, MeshSlot, PoolRange};
pub use resident::tables::bindless_texture_table::{BindlessTextureTable, TABLE_CAPACITY};
pub(crate) use resident::tables::bindless_texture_table::SlotBinding;
pub use resident::tables::frame_uniform_table::{
    pack_frame_uniforms, unpack_frame_uniforms, FrameUniformTable, FrameUniformsData,
    PLACEHOLDER_DIR_TO_LIGHT,
};
pub(crate) use resident::tables::frame_uniform_table::{
    FRAME_MODE_AO, FRAME_MODE_DEPTH, FRAME_MODE_IBL_DIFFUSE, FRAME_MODE_IBL_SPECULAR,
    FRAME_MODE_LAMBERT, FRAME_MODE_METALLIC, FRAME_MODE_NORMAL, FRAME_MODE_POSITION,
    FRAME_MODE_PROBE_BUCKETS, FRAME_MODE_REFLECTANCE, FRAME_MODE_ROUGHNESS, FRAME_MODE_SSAO,
    FRAME_MODE_UNLIT, FRAME_UBO_SIZE,
};
pub use resident::tables::instance_table::{
    conservative_world_aabb, decode_indirect_command, decode_lod_entry, decode_material_record,
    decode_model, decode_object_record, material_alpha_fields, material_is_transparent,
    pack_lod_entry, pack_material_record, pack_model, pack_object_record, IndirectCommandData,
    InstanceTable, LodEntryData, MaterialRecordData, ObjectRecordData, VisibilityRingOps,
    BLAS_ADDRESS_SIZE, GAP_MARK_SIZE, INDIRECT_COMMAND_SIZE, LOD_ENTRY_SIZE, LOD_LEVEL_SIZE,
    LOD_TABLE_STRIDE, MARK_SIZE, MATERIAL_RECORD_SIZE, MAX_LOD_LEVELS, MODEL_STRIDE,
    NO_TEXTURE_INDEX, OBJECT_RECORD_SIZE, OBJECT_TABLE_CAPACITY,
};
pub use resident::tables::light_record::{LightRecord, SpotLightDesc};

// ---- frame / stats / registry：帧编排与只读追踪 ----
pub use frame::feature_settings::register_feature_settings;
pub use frame::frame_pool::{FramePool, UploadWait};
pub use frame::frame_sync_settings::FrameSyncSettings;
pub use frame::render_features::RenderFeatures;
pub use frame::render_mode::RenderMode;
pub use frame::scene_resources::SceneResources;
pub use stats::egui_pass_timing::EguiPassTiming;
pub use stats::frame_trace::{FrameTrace, Prepared, SegmentId, SegmentOutcome, TraceState};
pub(crate) use stats::monitor_history::MonitorHistory;
pub use stats::perf_ledger::{FrameSample, GiGpuTimings, GpuTimer, PerfLedger, ShadowGpuTimings};
pub(crate) use registry::{ALL_PIPELINES, ALL_SETS};

// ---- passes::visibility（剔除 / Hi-Z / 遮挡 / LOD / indirect）----
pub use passes::visibility::{
    aabb_screen_rect, aabb_visible, apply_lod_params, decode_lod_gap_bits, frustum_planes,
    lod_raw_level, probe_occlusion_entries, read_cull_and_occlusion_marks, read_hiz_census,
    read_lod_census, sample_cull_visible_count, CullDiagnostics, CullDraw, CullMarksSnapshot,
    CullSettings, HizCensus, HizFrameDraw, IndirectDraw, IndirectStats, LodCensusInput,
    LodCensusRow, LodCensusSnapshot, LodDiagnostics, LodDraw, LodSettings, OcclusionDiagnostics,
    OcclusionDraw, OcclusionFallback, OcclusionGate, OcclusionProbeInput, OcclusionProbeOutput,
    OcclusionSettings, OcclusionVerdict, VisibilityDiagnosticsMut, VisibilityGpu,
    VisibilityPrepareInput, VisibilityPrepared, VisibilityStage,
};

// ---- passes::gbuffer / shadow / lighting / transparent ----
pub use passes::gbuffer::{GBufferFrameDraw, GBufferGpu, GBufferStage};
pub use passes::shadow::{
    apply_shadow_compact, apply_shadow_enabled, apply_shadow_settings, cascade_matrices,
    pack_shadow_uniforms, read_shadow_stats, ScreenShadowDraw, ScreenShadowRtBindings,
    ShadowBackend, ShadowBuildParams, ShadowCacheStats, ShadowCascadeInput, ShadowCascadeStats,
    ShadowCascades, ShadowDebugMode, ShadowFrameDraw, ShadowGpu, ShadowParamRanges, ShadowPasses,
    ShadowQuality, ShadowQualityPreset, ShadowScheduleDecision, ShadowScheduleInput,
    ShadowSetParams, ShadowSetResult, ShadowSettings, ShadowSlotStats, ShadowStage,
    ShadowStatsSnapshot, ShadowUiSnapshot, ShadowUniformsData, ShadowWriteDraw, MAX_MASK_CASCADES,
    SHADOW_CASCADES, SHADOW_FAR_MAP_SIZE, SHADOW_FLAG_PCSS, SHADOW_FLAG_RT_BACKEND,
    SHADOW_FLAG_SMOOTH_BLEND, SHADOW_FLAG_TRANSPARENT, SHADOW_MAP_SIZE, SHADOW_PARAM_RANGES,
};
pub use passes::lighting::cluster::{
    pack_cluster_uniforms, ClusterBuildDraw, ClusterFrameDraw, LightClusterTable,
};
pub use passes::lighting::{
    read_cluster_census, read_light_stats, remove_light_port, spawn_light_port, update_light_port,
    ClusterCensusSnapshot, ClusterMismatch, LightEntrySnapshot, LightParams, LightRemoveResult,
    LightSpawnResult, LightStatsSnapshot, LightUpdateParams, LightUpdateResult, LightingGpu,
    LightingStage,
};
pub use passes::transparent::{
    read_transparent_row_count, read_transparent_sort_snapshot, TransparentFrame, TransparentGpu,
    TransparentSortSnapshot, TransparentStage,
};

// ---- passes::sky / ibl ----
pub use passes::sky::{
    apply_sky_settings, apply_sky_uniform, read_sky_stats, SkyParamRanges, SkySetParams,
    SkySettings, SkySettingsSnapshot, SkyUniformParams, SKY_PARAM_RANGES,
};
pub use passes::ibl::{
    apply_ibl_settings, read_ibl_census, read_ibl_stats, IblBakeDraw, IblBakeInput,
    IblCensusParams, IblCensusSnapshot, IblFrameDraw, IblGpu, IblParamRanges, IblSetParams,
    IblSettings, IblSettingsSnapshot, IblStage, IBL_MODE_PROBE16, IBL_MODE_SH_L2, IBL_PARAM_RANGES,
};

// ---- passes::ssao / reflection / ray_tracing / gi ----
pub use passes::ssao::{
    apply_ssao_settings, read_ssao_dump, read_ssao_stats, SsaoDumpData, SsaoFrameDraw, SsaoGpu,
    SsaoSettings, SsaoSettingsPatch, SsaoStage, SsaoStatsSnapshot, SSAO_STEPS_RANGE,
    SSAO_UI_BIAS_RANGE, SSAO_UI_INTENSITY_RANGE, SSAO_UI_RADIUS_RANGE,
};
pub use passes::reflection::reflection_frame_draw::ReflectionFrameDraw;
pub use passes::reflection::reflection_ssr_pass::SsrFrameDraw;
pub use passes::reflection::{
    apply_ssr_settings, read_ssr_stats, ReflectionGpu, ReflectionSettings, ReflectionStage,
    SsrSetParams, SsrStatsParams,
};
pub use passes::ray_tracing::{
    apply_ray_tracing_settings, ray_debug_draw, read_ray_tracing_census, read_ray_tracing_dump,
    read_ray_tracing_stats, tlas_build_draw, RayScene, RayTracingCensusParams,
    RayTracingCensusSnapshot, RayTracingDumpParams, RayTracingDumpResult, RayTracingFrameDraw,
    RayTracingGpu, RayTracingPrepareInput, RayTracingSetParams, RayTracingSetResult,
    RayTracingSettings, RayTracingStage, RayTracingStatsSnapshot, TlasBuildMode, TlasDirtyHint,
};
pub use passes::gi::{
    gi_port, GiEmissiveIncrement, GiFrameState, GiGpu, GiPrepareContext, GiQuality, GiSettings,
    GiStage, GiUiSnapshot, GI_PARAM_RANGES,
};

// ---- passes::post / overlay ----
pub use passes::post::bloom::{
    pack_bloom_params, BloomFrameDraw, BloomParamsData, BloomSettings, TonemapCurve,
};
pub use passes::post::color_grading::{
    build_params as build_color_grading_params, estimate_cbcr, mood_gate,
    pack_color_grading_params, resolve_effective, smooth_gain, target_wb_gain, AutoWbState,
    ColorGradingParamsData, ColorGradingSettings, PRESETS as GRADING_PRESETS,
};
pub use passes::post::color_scope::{
    ColorScopeBindings, ColorScopeDomain, ColorScopeDraw, ColorScopeReader, ColorScopeSettings,
    ColorScopeSnapshot, ColorScopeTargets, COLOR_SCOPE_CBCR_EDGE,
};
pub use passes::post::exposure::{
    ExposureDraw, ExposureMode, ExposureParamsData, ExposureSettings,
};
pub use passes::post::post_chain::PostChainDraw;
pub use passes::post::smaa::{SmaaEdgeBlendDraw, SmaaNbDraw, SmaaSettings};
pub use passes::post::tod_grade::{TodGradeSettings, TodGradeState, TodKeyframe};
pub use passes::post::{
    apply_color_scope_settings, read_color_scope_snapshot, read_exposure_state,
    ColorScopeGetParams, ColorScopeSetParams, PostGpu, PostStage,
};
pub use passes::overlay::atlas_gpu::AtlasGpu;
pub use passes::overlay::overlay_pipeline::{OverlayPipeline, UiDraw, UiDrawCall, UiPaint};
pub use passes::overlay::ui_vertex_ring::UiVertexRing;
pub(crate) use passes::overlay::ui_vertex_ring::UiVertex;
