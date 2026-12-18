//! SSAO 两条 compute 管线配方与非 `Resource` 进程级封装。

use std::collections::HashSet;

use ash::vk;

use ash_render_core::error::Result;
use ash_render_core::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use ash_render_core::core::binding::set_layout::SetLayouts;
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::compute::ComputePipeline;
use ash_render_core::core::record::compute::ComputeHandles;
use ash_render_core::core::binding::shared_layouts::GBUFFER_SAMPLED_SET_DESC;
use ash_render_core::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;

use super::targets::SSAO_STORAGE_SET_DESC;

const COMPUTE: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;

/// 半分辨率 SSAO：读 G-buffer 深度/法线，写半分辨率 AO。
pub(crate) static SSAO_PIPELINE: PipelineDesc = PipelineDesc {
    label: "ssao",
    shader: "ssao",
    entries: &[c"cs_main"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &SSAO_STORAGE_SET_DESC,
    ],
    push: Some(PushRange {
        stages: COMPUTE,
        size: 32,
    }),
    color_formats: &[],
    depth_format: None,
};

/// 半分辨率 AO → 全分辨率 AO（2×2 象限双边上采样）。
pub(crate) static SSAO_UPSAMPLE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "ssao_upsample",
    shader: "ssao_upsample",
    entries: &[c"cs_main"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &SSAO_STORAGE_SET_DESC,
    ],
    push: Some(PushRange {
        stages: COMPUTE,
        size: 16,
    }),
    color_formats: &[],
    depth_format: None,
};

/// 两条 SSAO compute 管线（进程级，由 `SsaoGpu` 持有，先于 `targets` 销毁）。
pub(crate) struct SsaoPipelines {
    ssao: ComputePipeline,
    upsample: ComputePipeline,
}

impl SsaoPipelines {
    /// # Errors
    /// 管线布局对账或管线创建失败。
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        Ok(Self {
            ssao: ComputePipeline::new(ctx, &SSAO_PIPELINE, layouts, shaders)?,
            upsample: ComputePipeline::new(ctx, &SSAO_UPSAMPLE_PIPELINE, layouts, shaders)?,
        })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        shaders: &ShaderLibrary,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.ssao
            .reload_if_affected(ctx, &SSAO_PIPELINE, layouts, shaders, dirty, rebuilt)?;
        self.upsample.reload_if_affected(
            ctx,
            &SSAO_UPSAMPLE_PIPELINE,
            layouts,
            shaders,
            dirty,
            rebuilt,
        )
    }

    #[must_use]
    pub(crate) fn ssao(&self) -> ComputeHandles {
        self.ssao.handles()
    }

    #[must_use]
    pub(crate) fn upsample(&self) -> ComputeHandles {
        self.upsample.handles()
    }
}
