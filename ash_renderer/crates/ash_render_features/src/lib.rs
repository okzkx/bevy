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

use ash::vk;
use ash_render_core::core::binding::pipeline_layout::PipelineDesc;
use ash_render_core::core::binding::set_layout::SetLayoutDesc;
use ash_render_core::core::device::context::MAX_FRAMES_IN_FLIGHT;
use ash_render_core::core::port_error::PortError;

/// 校验并解析帧槽号：显式槽位越界时返回参数错误，缺省时回退最近写入槽（或 0）。
pub(crate) fn resolve_frame_slot(
    requested: Option<u32>,
    written: Option<usize>,
) -> Result<usize, PortError> {
    match requested {
        Some(s) => {
            let slot = s as usize;
            if slot >= MAX_FRAMES_IN_FLIGHT {
                return Err(PortError::invalid_params(format!(
                    "slot {s} 越界（有效范围 0..{MAX_FRAMES_IN_FLIGHT}）"
                )));
            }
            Ok(slot)
        }
        None => Ok(written.unwrap_or(0)),
    }
}

/// 解析并裁剪统计矩形：缺省覆盖整幅目标，越界部分裁剪至目标尺寸内。
pub(crate) fn clamp_stats_region(
    rect: Option<[u32; 4]>,
    extent: vk::Extent2D,
) -> (u32, u32, u32, u32) {
    let (x, y, w, h) = match rect {
        Some([x, y, w, h]) => (x, y, w, h),
        None => (0, 0, extent.width, extent.height),
    };
    let x = x.min(extent.width);
    let y = y.min(extent.height);
    let w = w.min(extent.width - x);
    let h = h.min(extent.height - y);
    (x, y, w, h)
}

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
