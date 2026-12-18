//! 布局契约登记表：按模块自声明清单（`PIPELINES` / `SET_LAYOUTS`）在编译期扁平汇总全仓全部
//! 管线配方与描述符集声明。各功能包只需维护本包清单，不再向本文件手工平铺上百条单个符号。
//!
//! 契约测试（`every_shader_entry_has_a_pipeline` 等）与运行期 BRP `ash_renderer/layout_contract`
//! 共用同一份 `ALL_PIPELINES` / `ALL_SETS`。

use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayoutDesc;
use crate::render::effects;
use crate::render::passes::{
    debug_draw, gbuffer, gi, ibl, lighting, overlay, post, ray_tracing, reflection, shadow, ssao,
    transparent, visibility,
};
use crate::render::resident::tables as resident_tables;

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

/// 各功能包自声明的管线清单（按 骨架核心 → 皮肤 → 末段调试工具壳 顺序汇总）。
const PIPELINE_GROUPS: &[&[&PipelineDesc]] = &[
    // 层 1 · 骨架核心
    visibility::PIPELINES,
    gbuffer::PIPELINES,
    lighting::PIPELINES,
    transparent::PIPELINES,
    ray_tracing::PIPELINES,
    // 层 2 · 皮肤（核心基础渲染）
    ibl::PIPELINES,
    shadow::PIPELINES,
    gi::PIPELINES,
    ssao::PIPELINES,
    reflection::PIPELINES,
    post::PIPELINES,
    // 末段 · 调试工具壳
    debug_draw::PIPELINES,
    overlay::PIPELINES,
    // 层 3 · 衣服（自声明切片自动接入 ABI 校验与热重载）
    effects::PIPELINES,
];

/// 各常驻表与功能包自声明的描述符集布局清单（按 骨架常驻表 → 骨架通道 → 皮肤 → 调试工具壳 汇总）。
const SET_GROUPS: &[&[&SetLayoutDesc]] = &[
    // 层 1 · 骨架常驻表与主干通道
    resident_tables::SET_LAYOUTS,
    visibility::SET_LAYOUTS,
    gbuffer::SET_LAYOUTS,
    lighting::SET_LAYOUTS,
    transparent::SET_LAYOUTS,
    ray_tracing::SET_LAYOUTS,
    // 层 2 · 皮肤（核心基础渲染）
    ibl::SET_LAYOUTS,
    shadow::SET_LAYOUTS,
    gi::SET_LAYOUTS,
    ssao::SET_LAYOUTS,
    reflection::SET_LAYOUTS,
    post::SET_LAYOUTS,
    // 末段 · 调试工具壳
    debug_draw::SET_LAYOUTS,
    // 层 3 · 衣服
    effects::SET_LAYOUTS,
];

const PIPELINE_COUNT: usize = count_slices(PIPELINE_GROUPS);
const SET_COUNT: usize = count_slices(SET_GROUPS);

const PIPELINES_FLAT: [&PipelineDesc; PIPELINE_COUNT] =
    flatten_slices(PIPELINE_GROUPS, PIPELINE_GROUPS[0][0]);
const SETS_FLAT: [&SetLayoutDesc; SET_COUNT] = flatten_slices(SET_GROUPS, SET_GROUPS[0][0]);

/// 宿主建的全部管线（由各功能包 `PIPELINES` 编译期扁平汇总）。
pub(crate) const ALL_PIPELINES: &[&PipelineDesc] = &PIPELINES_FLAT;

/// 宿主声明并建出的全部 set 布局（由常驻表与各功能包 `SET_LAYOUTS` 编译期扁平汇总）。
pub(crate) const ALL_SETS: &[&SetLayoutDesc] = &SETS_FLAT;

#[cfg(test)]
mod tests;
