//! Vulkan 渲染层顶层聚合门面：汇总 4 个渲染子包出口与全仓 `registry` 契约总表（71 管线 / 38 集 / 51 布局守卫）。

mod registry;

pub(crate) use self::registry::{ALL_LAYOUT_GATES, ALL_PIPELINES, ALL_SETS};

pub use ash_render_core::{
    aabb_visible, convert_mesh, decode_lod_gap_bits, frame_uniform_abi, frustum_planes, image_abi,
    image_spec, instance_abi, project_world_to_logical, ring_census_port, sampler_abi,
    take_buffer_alloc_summary, transfer_abi, BindlessTextureTable, BufferHandle, Context,
    ConvertedMesh, DescSet, EguiPassTiming, ExposureSettings, ExtensionBlackboardValue,
    FeatureBlackboardOutputs, FeatureCreateCtx, FeatureHostError, FeaturePassTrace,
    FeaturePrepareCtx, FeaturePrepareOutcome, FeatureResizeCtx, FeatureSummary, FeatureTier,
    FrameBlackboard, FrameBlackboardInit, FrameCameraInfo, FrameCoreSets, FrameCoreTargets,
    FramePool, FrameSample, FrameSceneInfo, FrameStageSpec, FrameSunInfo, FrameTimingInfo,
    FrameTrace, FrameUniformTable, FrameUniformsData, GpuBuffer, GpuFrameTimings, GpuImage,
    GpuRayPickHit, GpuRayPickHook, GpuRayPickOutcome, GpuTimer, ImageCache, ImageMipInfo,
    ImageSpec, InstanceTable, LayoutContractRegistry, LightBadgeHitTarget, LightGizmoKind,
    LightGizmoMarker, LightGizmoMarkerList, LightGizmoScreenHits, LightRecord,
    LocalLightLookupHook, LodSettings, MeshPool, MeshSlot, MonitorHistory, PassExecuteCtx,
    PerfLedger, PipelineReloader, PoolRange, PortError, Prepared, ProbeGBufferTargets, QueuedPass,
    RenderFeature, RenderFeatureHost, RenderMode, RenderPackLifecycle, RenderPackTier, RenderPass,
    RenderPassEvent, RenderPassQueue, ResizeContext, RuntimeShader, SegmentId, SegmentOutcome,
    SetLayouts, ShaderDependencyGraph, ShaderLibrary, ShaderReloadMode, ShaderReloadRecord,
    ShaderReloadRequest, ShaderReloadState, ShaderReloadTrigger, SlotBinding, SpotLightDesc,
    StageControl, StageDetailPage, StageGroup, StageToggle, Swapchain, TraceState, UploadWait,
    Uploader, VisibilityRingOps, DEFAULT_INDOOR_EXPOSURE_KEY, DEFAULT_OUTDOOR_DIAGONAL_M,
    DEFAULT_OUTDOOR_EXPOSURE_KEY,
    FRAME_STAGES, LIGHT_FLAG_SHADOW, LIGHT_TYPE_POINT, LIGHT_TYPE_SPOT, MAX_FRAMES_IN_FLIGHT,
    MAX_LOD_LEVELS, TABLE_CAPACITY,
};

pub use ash_render_base::{
    debug_draw_port, debug_draw_prep, lighting_port, post_config, post_port, ray_tracing_port,
    record_frame, register_base_settings, transparent_port, visibility_port, visibility_prep,
    AutoWbState, BloomSettings, ClusterBuildDraw, ClusterFrameDraw, ColorGradingSettings,
    ColorScopeReader, ColorScopeSettings, CoreRenderPacks, CoreRenderPacksBorrow,
    CoreRenderPacksMut, CoreRenderStages, CullDiagnostics, CullSettings, DebugDrawGpu,
    FrameSyncSettings, GBufferGpu, IndirectStats, LightClusterTable, LightGizmoSettings,
    LightGizmoStats, LightingGpu, LodDiagnostics, OcclusionDiagnostics, OcclusionFallback,
    OcclusionSettings, OutlineSettings, OutlineStats, OverlayGpu, PostGpu, PostPrepareInput,
    PostPrepared, RayScene, RayTracingFrameDraw, RayTracingGpu, RayTracingPrepareInput,
    RayTracingPrepared, RayTracingSettings, RenderFeatures, SceneResources, SlotVisibilityDiag,
    SmaaSettings, TlasDirtyHint, TodGradeState, TransparentFrame, TransparentGpu, UiDraw,
    UiDrawCall, UiPaint, UiVertex, VisibilityGpu, CORE_PACK_MANIFEST, POST_PARAM_RANGES,
};

pub use ash_render_features::{
    gi_port, ibl_port, reflection_port, register_feature_settings, shadow_port, sky_port,
    ssao_port, FeatureStages, GiQuality, GiSettings, GiUiSnapshot, IblSettings, ReflectionSettings,
    ShadowBackend, ShadowDebugMode, ShadowQuality, ShadowSettings, ShadowUiSnapshot, SkySettings,
    SsaoSettings, GI_FEATURE_ID, GI_PARAM_RANGES, IBL_FEATURE_ID, IBL_MODE_PROBE16, IBL_MODE_SH_L2,
    IBL_PARAM_RANGES, REFLECTION_FEATURE_ID, SHADOW_FEATURE_ID, SHADOW_PARAM_RANGES,
    SKY_PARAM_RANGES, SSAO_FEATURE_ID, SSAO_PARAM_RANGES, SSR_PARAM_RANGES,
};

pub use ash_render_extensions::{mount_extension_features, register_extension_settings};
