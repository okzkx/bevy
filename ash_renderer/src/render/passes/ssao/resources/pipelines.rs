//! SSAO 两条 compute 管线配方与非 `Resource` 进程级封装。

use std::collections::HashSet;

use ash::vk;

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::SetLayouts;
use crate::render::core::binding::shader_abi;
use crate::render::core::binding::shader_overrides::ShaderOverrides;
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::compute::ComputePipeline;
use crate::render::core::record::compute::ComputeHandles;
use crate::render::passes::gbuffer::gbuffer_targets::GBUFFER_SAMPLED_SET_DESC;
use crate::render::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;

use super::targets::SSAO_STORAGE_SET_DESC;

const COMPUTE: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;

/// 半分辨率 SSAO：读 G-buffer 深度/法线，写半分辨率 AO。
pub(crate) static SSAO_PIPELINE: PipelineDesc = PipelineDesc {
    label: "ssao",
    shader: &shader_abi::SSAO,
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
    shader: &shader_abi::SSAO_UPSAMPLE,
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
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        Ok(Self {
            ssao: ComputePipeline::new(ctx, &SSAO_PIPELINE, layouts)?,
            upsample: ComputePipeline::new(ctx, &SSAO_UPSAMPLE_PIPELINE, layouts)?,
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
        self.ssao
            .reload_if_affected(ctx, &SSAO_PIPELINE, layouts, overrides, dirty, rebuilt)?;
        self.upsample.reload_if_affected(
            ctx,
            &SSAO_UPSAMPLE_PIPELINE,
            layouts,
            overrides,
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
