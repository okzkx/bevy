//! present tonemap：HDR 加 Bloom，经所选色调曲线（[`crate::render::TonemapCurve`]）映射到
//! LDR 目标，再交给 SMAA。

use ash::vk;

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayouts;
use crate::render::core::binding::shader_abi;
use crate::render::core::pipeline::fullscreen::FullscreenPipeline;
use crate::render::core::record::graphics::PipelineRef;
use crate::render::passes::gbuffer::gbuffer_targets::GBUFFER_SAMPLED_SET_DESC;
use crate::render::passes::post::bloom::BLOOM_UP_SET_DESC;
use crate::render::passes::post::color_grading::COLOR_GRADING_SET_DESC;
use crate::render::passes::post::exposure::EXPOSURE_STATE_SET_DESC;
use crate::render::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;
use crate::render::Context;

/// set 依次为帧 UBO（调试模式旁路用）、G-buffer 采样集（取 HDR）、Bloom 升采样集
///（取 Bloom 结果和参数）、自动曝光的适应状态（取全帧曝光倍数）、显示域校色参数
///（曲线后、写 LDR 前；总开关关时 shader 整段旁路）。
pub(crate) static PRESENT_TONEMAP_PIPELINE: PipelineDesc = PipelineDesc {
    label: "present_tonemap",
    shader: &shader_abi::PRESENT_TONEMAP,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &BLOOM_UP_SET_DESC,
        &EXPOSURE_STATE_SET_DESC,
        &COLOR_GRADING_SET_DESC,
    ],
    push: None,
    color_formats: &[vk::Format::R8G8B8A8_UNORM],
    depth_format: None,
};

/// tonemap 管线（配方 [`PRESENT_TONEMAP_PIPELINE`]）。
#[derive(bevy::prelude::Resource)]
pub struct PresentTonemapPipeline {
    inner: FullscreenPipeline,
}

impl PresentTonemapPipeline {
    /// # Errors
    /// 配方对账不过，或 shader module / layout / pipeline 任一创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        Ok(Self {
            inner: FullscreenPipeline::new(ctx, &PRESENT_TONEMAP_PIPELINE, layouts)?,
        })
    }

    #[must_use]
    pub(crate) fn rec(&self) -> PipelineRef {
        self.inner.rec()
    }
}
