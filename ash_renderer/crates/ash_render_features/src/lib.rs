//! 核心特性渲染包（`ash_render_features`）：
//! 程序化天空、IBL、级联/屏幕阴影、表面缓存 GI、SSAO 与 SSR。
//! 全部 5 个可编程特性通道以 `FeatureTier::Feature` 托管于 `RenderFeatureHost`，
//! 与 `ash_render_base`、`ash_render_extensions` 严格平级并行编译。

pub mod feature_stages;
pub mod feature_settings;
pub mod gi;
pub mod ibl;
mod layout_gates;
pub mod reflection;
pub mod shadow;
pub mod sky;
pub mod ssao;

pub use self::feature_stages::FeatureStages;
pub use self::feature_settings::register_feature_settings;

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
    ibl::PIPELINES,
    shadow::PIPELINES,
    gi::PIPELINES,
    ssao::PIPELINES,
    reflection::PIPELINES,
];

const SET_GROUPS: &[&[&SetLayoutDesc]] = &[
    ibl::SET_LAYOUTS,
    shadow::SET_LAYOUTS,
    gi::SET_LAYOUTS,
    ssao::SET_LAYOUTS,
    reflection::SET_LAYOUTS,
];

const PIPELINE_COUNT: usize = count_slices(PIPELINE_GROUPS);
const SET_COUNT: usize = count_slices(SET_GROUPS);

const PIPELINES_FLAT: [&PipelineDesc; PIPELINE_COUNT] =
    flatten_slices(PIPELINE_GROUPS, PIPELINE_GROUPS[0][0]);
const SETS_FLAT: [&SetLayoutDesc; SET_COUNT] = flatten_slices(SET_GROUPS, SET_GROUPS[0][0]);

/// 本包全部特性层管线配方清单。
pub const PIPELINES: &[&PipelineDesc] = &PIPELINES_FLAT;

/// 本包全部特性层描述符集布局清单。
pub const SET_LAYOUTS: &[&SetLayoutDesc] = &SETS_FLAT;

/// 本包全部特性层跨端布局守卫清单。
pub use self::layout_gates::LAYOUT_GATES;

// ==== 顶层稳定门面出口（供上层 overlay / remote / driver 按包名直取） ====
pub use self::gi::{
    port as gi_port, GiQuality, GiSettings, GiUiSnapshot, GI_FEATURE_ID, GI_PARAM_RANGES,
};
pub use self::ibl::{
    port as ibl_port, IblSettings, IBL_FEATURE_ID, IBL_MODE_PROBE16, IBL_MODE_SH_L2,
    IBL_PARAM_RANGES,
};
pub use self::reflection::{
    port as reflection_port, ReflectionSettings, REFLECTION_FEATURE_ID, SSR_PARAM_RANGES,
};
pub use self::shadow::{
    port as shadow_port, ShadowBackend, ShadowDebugMode, ShadowQuality, ShadowSettings,
    ShadowUiSnapshot, SHADOW_FEATURE_ID, SHADOW_PARAM_RANGES,
};
pub use self::sky::{port as sky_port, SkySettings, SKY_PARAM_RANGES};
pub use self::ssao::{
    port as ssao_port, SsaoSettings, SSAO_FEATURE_ID, SSAO_PARAM_RANGES,
};
