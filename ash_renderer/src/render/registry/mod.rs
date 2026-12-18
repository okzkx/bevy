//! 布局契约登记表：按渲染子包自声明清单（`PIPELINES` / `SET_LAYOUTS`）在编译期扁平汇总全仓全部
//! 管线配方与描述符集声明（70 管线 / 38 描述符集）。
//!
//! 契约测试（`every_shader_entry_has_a_pipeline` 等）与运行期 BRP `ash_renderer/layout_contract`
//! 共用同一份 `ALL_PIPELINES` / `ALL_SETS`。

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

/// 各渲染子包自声明的管线清单（按 基础层与调试壳 → 特性层 → 扩展层 顺序汇总）。
const PIPELINE_GROUPS: &[&[&PipelineDesc]] = &[
    ash_render_base::PIPELINES,
    ash_render_features::PIPELINES,
    ash_render_extensions::PIPELINES,
];

/// 各渲染子包自声明的描述符集布局清单（按 底座常驻表 → 基础与调试壳 → 特性层 → 扩展层 汇总）。
const SET_GROUPS: &[&[&SetLayoutDesc]] = &[
    ash_render_core::SET_LAYOUTS,
    ash_render_base::SET_LAYOUTS,
    ash_render_features::SET_LAYOUTS,
    ash_render_extensions::SET_LAYOUTS,
];

const PIPELINE_COUNT: usize = count_slices(PIPELINE_GROUPS);
const SET_COUNT: usize = count_slices(SET_GROUPS);

const PIPELINES_FLAT: [&PipelineDesc; PIPELINE_COUNT] =
    flatten_slices(PIPELINE_GROUPS, PIPELINE_GROUPS[0][0]);
const SETS_FLAT: [&SetLayoutDesc; SET_COUNT] = flatten_slices(SET_GROUPS, SET_GROUPS[0][0]);

/// 宿主建的全部管线（由渲染各子包 `PIPELINES` 编译期扁平汇总）。
pub(crate) const ALL_PIPELINES: &[&PipelineDesc] = &PIPELINES_FLAT;

/// 宿主声明并建出的全部 set 布局（由渲染各子包 `SET_LAYOUTS` 编译期扁平汇总）。
pub(crate) const ALL_SETS: &[&SetLayoutDesc] = &SETS_FLAT;

#[cfg(test)]
mod tests;
