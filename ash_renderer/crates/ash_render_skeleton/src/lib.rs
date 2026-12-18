//! 骨架核心与末段调试工具壳（`ash_render_skeleton`）：
//! 6 个骨架直管主干通道（可见性/G-buffer/聚类光照/透明/光追底座/后处理出口）、
//! 整帧录制编排（`frame`），以及 2 个末段调试工具壳（`debug_draw`/`overlay`）。
//! 与 `ash_render_skin`、`ash_render_effects` 严格平级并行编译，零跨层耦合。

pub mod debug_draw;
pub mod frame;
pub mod gbuffer;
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

/// 本包全部骨架与调试壳管线配方清单。
pub const PIPELINES: &[&PipelineDesc] = &PIPELINES_FLAT;

/// 本包全部骨架与调试壳描述符集布局清单。
pub const SET_LAYOUTS: &[&SetLayoutDesc] = &SETS_FLAT;
