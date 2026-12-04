use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::SetLayouts;
use crate::render::core::binding::shader_abi;
use crate::render::core::pipeline::compute::ComputePipeline;
use crate::render::core::record::compute::ComputeHandles;
use crate::render::passes::ambient::ssao_targets::SSAO_STORAGE_SET_DESC;
use crate::render::passes::gbuffer::gbuffer_targets::GBUFFER_SAMPLED_SET_DESC;
use crate::render::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;
use crate::render::Context;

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

/// 两条 SSAO compute 管线（进程级：布局与 shader 都不随 resize 变）。
#[derive(Resource)]
pub struct SsaoPipelines {
    ssao: ComputePipeline,
    upsample: ComputePipeline,
}

impl SsaoPipelines {
    /// # Errors
    /// 管线布局对账或管线创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        Ok(Self {
            ssao: ComputePipeline::new(ctx, &SSAO_PIPELINE, layouts)?,
            upsample: ComputePipeline::new(ctx, &SSAO_UPSAMPLE_PIPELINE, layouts)?,
        })
    }

    /// SSAO 半分辨率 compute 的录制句柄。
    #[must_use]
    pub fn ssao(&self) -> ComputeHandles {
        self.ssao.handles()
    }

    /// 上采样 compute 的录制句柄。
    #[must_use]
    pub fn upsample(&self) -> ComputeHandles {
        self.upsample.handles()
    }
}
