//! 后处理全链 10 条管线配方与非 `Resource` 管线族封装（全部统一消费 [`LDR_FORMAT`]）。

use ash_render_core::error::Result;
use ash_render_core::core::binding::pipeline_layout::PipelineDesc;
use ash_render_core::core::binding::set_layout::SetLayouts;
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::device::swapchain::SWAPCHAIN_COLOR_FORMAT;
use ash_render_core::core::pipeline::compute::ComputePipeline;
use ash_render_core::core::pipeline::fullscreen::FullscreenPipeline;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::core::record::compute::ComputeHandles;
use ash_render_core::core::record::graphics::PipelineRef;
use ash_render_core::core::target::color::HDR_FORMAT;
use ash_render_core::core::binding::shared_layouts::GBUFFER_SAMPLED_SET_DESC;
use ash_render_core::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;

use super::super::config::COLOR_SCOPE_PUSH_BYTES;
use super::bloom_targets::{BLOOM_TEX_SET_DESC, BLOOM_UP_SET_DESC};
use super::color_scope_buffers::COLOR_SCOPE_SET_DESC;
use super::exposure_buffers::{EXPOSURE_SET_DESC, EXPOSURE_STATE_SET_DESC};
use super::grading_targets::COLOR_GRADING_SET_DESC;
use super::smaa_targets::{LDR_FORMAT, SMAA_A_SET_DESC, SMAA_B_SET_DESC, SMAA_DATA_FORMAT};

// ===== Bloom 管线配方 =====

pub(crate) static BLOOM_PREFILTER_PIPELINE: PipelineDesc = PipelineDesc::fullscreen(
    "bloom_prefilter",
    "bloom_prefilter",
    &[&GBUFFER_SAMPLED_SET_DESC],
    &[HDR_FORMAT],
);

pub(crate) static BLOOM_DOWN_PIPELINE: PipelineDesc = PipelineDesc::fullscreen(
    "bloom_down",
    "bloom_down",
    &[&BLOOM_TEX_SET_DESC],
    &[HDR_FORMAT],
);

pub(crate) static BLOOM_UP_PIPELINE: PipelineDesc = PipelineDesc::fullscreen(
    "bloom_up",
    "bloom_up",
    &[&BLOOM_UP_SET_DESC],
    &[HDR_FORMAT],
);

// ===== 自动曝光管线配方 =====

pub(crate) static EXPOSURE_MEASURE_PIPELINE: PipelineDesc = PipelineDesc::compute_entries(
    "exposure_measure",
    "exposure",
    &[c"cs_measure"],
    &[&EXPOSURE_SET_DESC],
    0,
);

pub(crate) static EXPOSURE_ADAPT_PIPELINE: PipelineDesc = PipelineDesc::compute_entries(
    "exposure_adapt",
    "exposure",
    &[c"cs_adapt"],
    &[&EXPOSURE_SET_DESC],
    0,
);

// ===== 颜色校验管线配方 =====

pub(crate) static COLOR_SCOPE_PIPELINE: PipelineDesc = PipelineDesc::compute(
    "color_scope",
    "color_scope",
    &[&COLOR_SCOPE_SET_DESC],
    COLOR_SCOPE_PUSH_BYTES,
);

// ===== Present Tonemap 管线配方 =====

pub static PRESENT_TONEMAP_PIPELINE: PipelineDesc = PipelineDesc::fullscreen(
    "present_tonemap",
    "present_tonemap",
    &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &BLOOM_UP_SET_DESC,
        &EXPOSURE_STATE_SET_DESC,
        &COLOR_GRADING_SET_DESC,
    ],
    &[LDR_FORMAT],
);

// ===== SMAA 管线配方 =====

pub(crate) static SMAA_EDGE_PIPELINE: PipelineDesc = PipelineDesc::fullscreen(
    "smaa_edge",
    "smaa_edge",
    &[&SMAA_A_SET_DESC],
    &[SMAA_DATA_FORMAT],
);

pub(crate) static SMAA_BLEND_PIPELINE: PipelineDesc = PipelineDesc::fullscreen(
    "smaa_blend",
    "smaa_blend",
    &[&SMAA_A_SET_DESC],
    &[SMAA_DATA_FORMAT],
);

pub(crate) static SMAA_NEIGHBORHOOD_PIPELINE: PipelineDesc = PipelineDesc::fullscreen(
    "smaa_neighborhood",
    "smaa_neighborhood",
    &[&SMAA_B_SET_DESC],
    &[SWAPCHAIN_COLOR_FORMAT],
);

// ===== 管线族封装（全部由 PostGpu 独占，无独立 Resource） =====

pub(crate) struct BloomPipelines {
    prefilter: FullscreenPipeline,
    down: FullscreenPipeline,
    up: FullscreenPipeline,
}

impl BloomPipelines {
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        Ok(Self {
            prefilter: FullscreenPipeline::new(ctx, &BLOOM_PREFILTER_PIPELINE, layouts, shaders)?,
            down: FullscreenPipeline::new(ctx, &BLOOM_DOWN_PIPELINE, layouts, shaders)?,
            up: FullscreenPipeline::new(ctx, &BLOOM_UP_PIPELINE, layouts, shaders)?,
        })
    }

    pub(crate) fn reload_if_affected(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        r.fullscreen(&mut self.prefilter, &BLOOM_PREFILTER_PIPELINE)?;
        r.fullscreen(&mut self.down, &BLOOM_DOWN_PIPELINE)?;
        r.fullscreen(&mut self.up, &BLOOM_UP_PIPELINE)?;
        Ok(())
    }

    #[must_use]
    pub(crate) fn prefilter_rec(&self) -> PipelineRef {
        self.prefilter.rec()
    }

    #[must_use]
    pub(crate) fn down_rec(&self) -> PipelineRef {
        self.down.rec()
    }

    #[must_use]
    pub(crate) fn up_rec(&self) -> PipelineRef {
        self.up.rec()
    }
}

pub(crate) struct ExposurePipelines {
    measure: ComputePipeline,
    adapt: ComputePipeline,
}

impl ExposurePipelines {
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        Ok(Self {
            measure: ComputePipeline::new(ctx, &EXPOSURE_MEASURE_PIPELINE, layouts, shaders)?,
            adapt: ComputePipeline::new(ctx, &EXPOSURE_ADAPT_PIPELINE, layouts, shaders)?,
        })
    }

    pub(crate) fn reload_if_affected(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        r.compute(&mut self.measure, &EXPOSURE_MEASURE_PIPELINE)?;
        r.compute(&mut self.adapt, &EXPOSURE_ADAPT_PIPELINE)?;
        Ok(())
    }

    #[must_use]
    pub(crate) fn measure(&self) -> ComputeHandles {
        self.measure.handles()
    }

    #[must_use]
    pub(crate) fn adapt(&self) -> ComputeHandles {
        self.adapt.handles()
    }
}

pub(crate) struct ColorScopePipelines {
    scope: ComputePipeline,
}

impl ColorScopePipelines {
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        Ok(Self {
            scope: ComputePipeline::new(ctx, &COLOR_SCOPE_PIPELINE, layouts, shaders)?,
        })
    }

    pub(crate) fn reload_if_affected(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        r.compute(&mut self.scope, &COLOR_SCOPE_PIPELINE)?;
        Ok(())
    }

    #[must_use]
    pub(crate) fn handles(&self) -> ComputeHandles {
        self.scope.handles()
    }
}

pub(crate) struct PresentTonemapPipeline {
    inner: FullscreenPipeline,
}

impl PresentTonemapPipeline {
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        Ok(Self {
            inner: FullscreenPipeline::new(ctx, &PRESENT_TONEMAP_PIPELINE, layouts, shaders)?,
        })
    }

    pub(crate) fn reload_if_affected(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        r.fullscreen(&mut self.inner, &PRESENT_TONEMAP_PIPELINE)?;
        Ok(())
    }

    #[must_use]
    pub(crate) fn rec(&self) -> PipelineRef {
        self.inner.rec()
    }
}

pub(crate) struct SmaaPipelines {
    edge: FullscreenPipeline,
    blend: FullscreenPipeline,
    neighborhood: FullscreenPipeline,
}

impl SmaaPipelines {
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        Ok(Self {
            edge: FullscreenPipeline::new(ctx, &SMAA_EDGE_PIPELINE, layouts, shaders)?,
            blend: FullscreenPipeline::new(ctx, &SMAA_BLEND_PIPELINE, layouts, shaders)?,
            neighborhood: FullscreenPipeline::new(
                ctx,
                &SMAA_NEIGHBORHOOD_PIPELINE,
                layouts,
                shaders,
            )?,
        })
    }

    pub(crate) fn reload_if_affected(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        r.fullscreen(&mut self.edge, &SMAA_EDGE_PIPELINE)?;
        r.fullscreen(&mut self.blend, &SMAA_BLEND_PIPELINE)?;
        r.fullscreen(&mut self.neighborhood, &SMAA_NEIGHBORHOOD_PIPELINE)?;
        Ok(())
    }

    #[must_use]
    pub(crate) fn edge_rec(&self) -> PipelineRef {
        self.edge.rec()
    }

    #[must_use]
    pub(crate) fn blend_rec(&self) -> PipelineRef {
        self.blend.rec()
    }

    #[must_use]
    pub(crate) fn neighborhood_rec(&self) -> PipelineRef {
        self.neighborhood.rec()
    }
}
