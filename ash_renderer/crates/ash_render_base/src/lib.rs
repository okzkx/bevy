//! 基础层与末段调试工具壳（`ash_render_base`）：
//! 6 个基础直管主干通道（可见性/G-buffer/聚类光照/透明/光追底座/后处理出口）、
//! 整帧录制编排（`frame`），以及 2 个末段调试工具壳（`debug_draw`/`overlay`）。
//! 与 `ash_render_features`、`ash_render_extensions` 严格平级并行编译，零跨层耦合。

pub mod debug_draw;
pub mod frame;
pub mod gbuffer;
mod layout_gates;
pub mod lighting;
pub mod overlay;
pub mod post;
pub mod ray_tracing;
pub mod transparent;
pub mod visibility;

use ash_render_core::core::binding::pipeline_layout::PipelineDesc;
use ash_render_core::core::binding::set_layout::SetLayoutDesc;

const fn count_slices<T>(groups: &[&[T]]) -> usize {
    let mut total = 0usize;
    let mut g = 0usize;
    while g < groups.len() {
        total += groups[g].len();
        g += 1;
    }
    total
}

const fn flatten_slices<T: Copy, const N: usize>(groups: &[&[T]], placeholder: T) -> [T; N] {
    let mut out = [placeholder; N];
    let mut dst = 0usize;
    let mut g = 0usize;
    while g < groups.len() {
        let mut i = 0usize;
        while i < groups[g].len() {
            out[dst] = groups[g][i];
            dst += 1;
            i += 1;
        }
        g += 1;
    }
    out
}

const PIPELINE_GROUPS: &[&[&PipelineDesc]] = &[
    visibility::PIPELINES,
    gbuffer::PIPELINES,
    lighting::PIPELINES,
    transparent::PIPELINES,
    ray_tracing::PIPELINES,
    post::PIPELINES,
    debug_draw::PIPELINES,
    overlay::PIPELINES,
];

const SET_GROUPS: &[&[&SetLayoutDesc]] = &[
    visibility::SET_LAYOUTS,
    gbuffer::SET_LAYOUTS,
    lighting::SET_LAYOUTS,
    transparent::SET_LAYOUTS,
    ray_tracing::SET_LAYOUTS,
    post::SET_LAYOUTS,
    debug_draw::SET_LAYOUTS,
];

const PIPELINE_COUNT: usize = count_slices(PIPELINE_GROUPS);
const SET_COUNT: usize = count_slices(SET_GROUPS);

const PIPELINES_FLAT: [&PipelineDesc; PIPELINE_COUNT] =
    flatten_slices(PIPELINE_GROUPS, PIPELINE_GROUPS[0][0]);
const SETS_FLAT: [&SetLayoutDesc; SET_COUNT] = flatten_slices(SET_GROUPS, SET_GROUPS[0][0]);

/// 本包全部基础层与调试壳管线配方清单。
pub const PIPELINES: &[&PipelineDesc] = &PIPELINES_FLAT;

/// 本包全部基础层与调试壳描述符集布局清单。
pub const SET_LAYOUTS: &[&SetLayoutDesc] = &SETS_FLAT;

/// 本包全部基础层与调试壳跨端布局守卫清单。
pub use self::layout_gates::LAYOUT_GATES;

// ==== 顶层稳定门面出口（供上层 overlay / remote / driver 按包名直取） ====
pub use self::debug_draw as debug_draw_prep;
pub use self::debug_draw::{
    port as debug_draw_port, DebugDrawGpu, LightGizmoSettings, LightGizmoStats, OutlineSettings,
    OutlineStats,
};
pub use self::frame::core_render_packs::{
    CoreRenderPacks, CoreRenderPacksBorrow, CoreRenderPacksMut, CoreRenderStages,
    CORE_PACK_MANIFEST,
};
pub use self::frame::base_settings::register_base_settings;
pub use self::frame::frame_sync_settings::FrameSyncSettings;
pub use self::frame::record_frame::record_frame;
pub use self::frame::render_features::RenderFeatures;
pub use self::frame::scene_resources::SceneResources;
pub use self::gbuffer::GBufferGpu;
pub use self::lighting::cluster::{ClusterBuildDraw, ClusterFrameDraw, LightClusterTable};
pub use self::lighting::{port as lighting_port, LightingGpu};
pub use self::overlay::{OverlayGpu, UiDraw, UiDrawCall, UiPaint, UiVertex};
pub use self::post::{
    config as post_config, port as post_port, AutoWbState, BloomSettings, ColorGradingSettings,
    ColorScopeReader, ColorScopeSettings, PostGpu, PostPrepareInput, PostPrepared, SmaaSettings,
    TodGradeState, POST_PARAM_RANGES,
};
pub use self::ray_tracing::{
    port as ray_tracing_port, RayScene, RayTracingFrameDraw, RayTracingGpu, RayTracingPrepareInput,
    RayTracingPrepared, RayTracingSettings, TlasDirtyHint,
};
pub use self::transparent::{port as transparent_port, TransparentFrame, TransparentGpu};
pub use self::visibility as visibility_prep;
pub use self::visibility::{
    port as visibility_port, CullDiagnostics, CullSettings, IndirectStats, LodDiagnostics,
    OcclusionDiagnostics, OcclusionFallback, OcclusionSettings, SlotVisibilityDiag, VisibilityGpu,
};
