//! 后处理全链 10 条管线配方与非 `Resource` 管线族封装（全部统一消费 [`LDR_FORMAT`]）。

use std::collections::HashSet;

use ash::vk;

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::SetLayouts;
use crate::render::core::binding::shader_abi;
use crate::render::core::binding::shader_overrides::ShaderOverrides;
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::compute::ComputePipeline;
use crate::render::core::pipeline::fullscreen::FullscreenPipeline;
use crate::render::core::record::compute::ComputeHandles;
use crate::render::core::record::graphics::PipelineRef;
use crate::render::passes::gbuffer::gbuffer_targets::GBUFFER_SAMPLED_SET_DESC;
use crate::render::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;
use crate::render::core::device::swapchain::SWAPCHAIN_COLOR_FORMAT;
use crate::render::core::target::color::HDR_FORMAT;

use super::super::config::COLOR_SCOPE_PUSH_BYTES;
use super::bloom_targets::{BLOOM_TEX_SET_DESC, BLOOM_UP_SET_DESC};
use super::color_scope_buffers::COLOR_SCOPE_SET_DESC;
use super::exposure_buffers::{EXPOSURE_SET_DESC, EXPOSURE_STATE_SET_DESC};
use super::grading_targets::COLOR_GRADING_SET_DESC;
use super::smaa_targets::{LDR_FORMAT, SMAA_A_SET_DESC, SMAA_B_SET_DESC, SMAA_DATA_FORMAT};

const COMPUTE: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;

// ===== Bloom 管线配方 =====

pub(crate) static BLOOM_PREFILTER_PIPELINE: PipelineDesc = PipelineDesc {
    label: "bloom_prefilter",
    shader: &shader_abi::BLOOM_PREFILTER,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[&GBUFFER_SAMPLED_SET_DESC],
    push: None,
    color_formats: &[HDR_FORMAT],
    depth_format: None,
};

pub(crate) static BLOOM_DOWN_PIPELINE: PipelineDesc = PipelineDesc {
    label: "bloom_down",
    shader: &shader_abi::BLOOM_DOWN,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[&BLOOM_TEX_SET_DESC],
    push: None,
    color_formats: &[HDR_FORMAT],
    depth_format: None,
};

pub(crate) static BLOOM_UP_PIPELINE: PipelineDesc = PipelineDesc {
    label: "bloom_up",
    shader: &shader_abi::BLOOM_UP,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[&BLOOM_UP_SET_DESC],
    push: None,
    color_formats: &[HDR_FORMAT],
    depth_format: None,
};

// ===== 自动曝光管线配方 =====

pub(crate) static EXPOSURE_MEASURE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "exposure_measure",
    shader: &shader_abi::EXPOSURE,
    entries: &[c"cs_measure"],
    sets: &[&EXPOSURE_SET_DESC],
    push: None,
    color_formats: &[],
    depth_format: None,
};

pub(crate) static EXPOSURE_ADAPT_PIPELINE: PipelineDesc = PipelineDesc {
    label: "exposure_adapt",
    shader: &shader_abi::EXPOSURE,
    entries: &[c"cs_adapt"],
    sets: &[&EXPOSURE_SET_DESC],
    push: None,
    color_formats: &[],
    depth_format: None,
};

// ===== 颜色校验管线配方 =====

pub(crate) static COLOR_SCOPE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "color_scope",
    shader: &shader_abi::COLOR_SCOPE,
    entries: &[c"cs_main"],
    sets: &[&COLOR_SCOPE_SET_DESC],
    push: Some(PushRange {
        stages: COMPUTE,
        size: COLOR_SCOPE_PUSH_BYTES,
    }),
    color_formats: &[],
    depth_format: None,
};

// ===== Present Tonemap 管线配方 =====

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
    color_formats: &[LDR_FORMAT],
    depth_format: None,
};

// ===== SMAA 管线配方 =====

pub(crate) static SMAA_EDGE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "smaa_edge",
    shader: &shader_abi::SMAA_EDGE,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[&SMAA_A_SET_DESC],
    push: None,
    color_formats: &[SMAA_DATA_FORMAT],
    depth_format: None,
};

pub(crate) static SMAA_BLEND_PIPELINE: PipelineDesc = PipelineDesc {
    label: "smaa_blend",
    shader: &shader_abi::SMAA_BLEND,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[&SMAA_A_SET_DESC],
    push: None,
    color_formats: &[SMAA_DATA_FORMAT],
    depth_format: None,
};

pub(crate) static SMAA_NEIGHBORHOOD_PIPELINE: PipelineDesc = PipelineDesc {
    label: "smaa_neighborhood",
    shader: &shader_abi::SMAA_NEIGHBORHOOD,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[&SMAA_B_SET_DESC],
    push: None,
    color_formats: &[SWAPCHAIN_COLOR_FORMAT],
    depth_format: None,
};

// ===== 管线族封装（全部由 PostGpu 独占，无独立 Resource） =====

pub(crate) struct BloomPipelines {
    prefilter: FullscreenPipeline,
    down: FullscreenPipeline,
    up: FullscreenPipeline,
}

impl BloomPipelines {
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        Ok(Self {
            prefilter: FullscreenPipeline::new(ctx, &BLOOM_PREFILTER_PIPELINE, layouts)?,
            down: FullscreenPipeline::new(ctx, &BLOOM_DOWN_PIPELINE, layouts)?,
            up: FullscreenPipeline::new(ctx, &BLOOM_UP_PIPELINE, layouts)?,
        })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.prefilter.reload_if_affected(
            ctx,
            &BLOOM_PREFILTER_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.down.reload_if_affected(
            ctx,
            &BLOOM_DOWN_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.up
            .reload_if_affected(ctx, &BLOOM_UP_PIPELINE, layouts, overrides, dirty, rebuilt)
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
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        Ok(Self {
            measure: ComputePipeline::new(ctx, &EXPOSURE_MEASURE_PIPELINE, layouts)?,
            adapt: ComputePipeline::new(ctx, &EXPOSURE_ADAPT_PIPELINE, layouts)?,
        })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.measure.reload_if_affected(
            ctx,
            &EXPOSURE_MEASURE_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.adapt.reload_if_affected(
            ctx,
            &EXPOSURE_ADAPT_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )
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
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        Ok(Self {
            scope: ComputePipeline::new(ctx, &COLOR_SCOPE_PIPELINE, layouts)?,
        })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.scope.reload_if_affected(
            ctx,
            &COLOR_SCOPE_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )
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
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        Ok(Self {
            inner: FullscreenPipeline::new(ctx, &PRESENT_TONEMAP_PIPELINE, layouts)?,
        })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.inner.reload_if_affected(
            ctx,
            &PRESENT_TONEMAP_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )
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
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        Ok(Self {
            edge: FullscreenPipeline::new(ctx, &SMAA_EDGE_PIPELINE, layouts)?,
            blend: FullscreenPipeline::new(ctx, &SMAA_BLEND_PIPELINE, layouts)?,
            neighborhood: FullscreenPipeline::new(ctx, &SMAA_NEIGHBORHOOD_PIPELINE, layouts)?,
        })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.edge.reload_if_affected(
            ctx,
            &SMAA_EDGE_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.blend.reload_if_affected(
            ctx,
            &SMAA_BLEND_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.neighborhood.reload_if_affected(
            ctx,
            &SMAA_NEIGHBORHOOD_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )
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
