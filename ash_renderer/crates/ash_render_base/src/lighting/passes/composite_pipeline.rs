//! 延迟光照合成：读 G-buffer、光源分簇、阴影、IBL、SCGI、SSAO 与独立屏幕阴影遮罩，
//! 把不透明物体的光照累积输出到 HDR 目标。

use ash_render_core::error::Result;
use ash_render_core::core::binding::pipeline_layout::PipelineDesc;
use ash_render_core::core::binding::set_layout::SetLayouts;
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::fullscreen::FullscreenPipeline;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::core::record::graphics::PipelineRef;
use ash_render_core::core::binding::shared_layouts::{
    GBUFFER_SAMPLED_SET_DESC, IBL_SET_DESC, SCGI_SAMPLE_SET_DESC, SHADOW_MASK_SET_DESC,
    SHADOW_SET_DESC, SSAO_SAMPLE_SET_DESC,
};
use ash_render_core::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;

use super::super::resources::LIGHT_CLUSTER_SET_DESC;

/// set 依次为帧 UBO、G-buffer 采样集、光源分簇集、阴影集、IBL 集、SCGI 辐照度、
/// SSAO 全分辨率 AO、独立屏幕阴影遮罩。
pub static GBUFFER_COMPOSITE_PIPELINE: PipelineDesc = PipelineDesc::fullscreen(
    "gbuffer_composite",
    "gbuffer_composite",
    &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &LIGHT_CLUSTER_SET_DESC,
        &SHADOW_SET_DESC,
        &IBL_SET_DESC,
        &SCGI_SAMPLE_SET_DESC,
        &SSAO_SAMPLE_SET_DESC,
        &SHADOW_MASK_SET_DESC,
    ],
    &[ash_render_core::core::target::color::HDR_FORMAT],
);

/// 合成管线（配方 [`GBUFFER_COMPOSITE_PIPELINE`]）；用到的布局归各自资源，本管线先于它们销毁。
pub struct CompositePipeline {
    inner: FullscreenPipeline,
}

impl CompositePipeline {
    /// # Errors
    /// 配方对账不过，或 shader module / layout / pipeline 任一创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        Ok(Self {
            inner: FullscreenPipeline::new(ctx, &GBUFFER_COMPOSITE_PIPELINE, layouts, shaders)?,
        })
    }

    pub(crate) fn reload_if_affected(&mut self, reloader: &mut PipelineReloader<'_>) -> Result<()> {
        reloader.fullscreen(&mut self.inner, &GBUFFER_COMPOSITE_PIPELINE)?;
        Ok(())
    }

    #[must_use]
    pub(crate) fn rec(&self) -> PipelineRef {
        self.inner.rec()
    }
}
