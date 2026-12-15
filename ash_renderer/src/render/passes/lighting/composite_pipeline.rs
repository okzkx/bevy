//! 延迟光照合成：读 G-buffer、光源分簇和阴影，把不透明物体的光照算进 HDR 目标。

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayouts;
use crate::render::core::binding::shader_abi;
use crate::render::core::pipeline::fullscreen::FullscreenPipeline;
use crate::render::core::record::graphics::PipelineRef;
use crate::render::passes::gbuffer::gbuffer_targets::GBUFFER_SAMPLED_SET_DESC;
use crate::render::passes::gi::resources::SCGI_SAMPLE_SET_DESC;
use crate::render::passes::ibl::IBL_SET_DESC;
use crate::render::passes::lighting::cluster::LIGHT_CLUSTER_SET_DESC;
use crate::render::passes::shadow::resources::{SHADOW_MASK_SET_DESC, SHADOW_SET_DESC};
use crate::render::passes::ssao::ssao_targets::SSAO_SAMPLE_SET_DESC;
use crate::render::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;
use crate::render::Context;

/// set 依次为帧 UBO、G-buffer 采样集、光源分簇集、阴影集、IBL 集、SCGI 辐照度、
/// SSAO 全分辨率 AO、独立屏幕阴影遮罩。
pub(crate) static GBUFFER_COMPOSITE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gbuffer_composite",
    shader: &shader_abi::GBUFFER_COMPOSITE,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &LIGHT_CLUSTER_SET_DESC,
        &SHADOW_SET_DESC,
        &IBL_SET_DESC,
        // 第 6 集 = SCGI 全分辨率辐照度（按像素 `textureLoad`，不走采样器）
        &SCGI_SAMPLE_SET_DESC,
        // 第 7 集 = SSAO 全分辨率 AO（关档绑 1×1 白图，乘 1.0 恒等；集恒绑保 layout 恒定）
        &SSAO_SAMPLE_SET_DESC,
        // 第 8 集 = 独立全屏阴影遮罩（关档绑 1×1 白图，乘 1.0 恒等；集恒绑保 layout 恒定）
        &SHADOW_MASK_SET_DESC,
    ],
    push: None,
    color_formats: &[crate::render::HDR_FORMAT],
    depth_format: None,
};

/// 合成管线（配方 [`GBUFFER_COMPOSITE_PIPELINE`]）；用到的布局归各自资源，本管线要
/// 先于它们销毁。
#[derive(bevy::prelude::Resource)]
pub struct CompositePipeline {
    inner: FullscreenPipeline,
}

impl CompositePipeline {
    /// # Errors
    /// 配方对账不过，或 shader module / layout / pipeline 任一创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        Ok(Self {
            inner: FullscreenPipeline::new(ctx, &GBUFFER_COMPOSITE_PIPELINE, layouts)?,
        })
    }

    #[must_use]
    pub(crate) fn rec(&self) -> PipelineRef {
        self.inner.rec()
    }
}
