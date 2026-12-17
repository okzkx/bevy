//! IBL 七条内部 compute 管线配方与非 `Option` 管线族封装。

use std::collections::HashSet;

use ash::vk;

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::SetLayouts;
use crate::render::core::binding::shader_abi;
use crate::render::core::binding::shader_overrides::ShaderOverrides;
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::compute::ComputePipeline;

use super::super::resources::{
    IBL_CAPTURE_SET_DESC, IBL_CUBE_MIPS, IBL_DFG_SET_DESC, IBL_GLOBAL_PROBE_SET_DESC,
    IBL_PREFILTER_SET_DESC, IBL_SH_CHECK_SET_DESC, IBL_SH_PROJECT_SET_DESC, IBL_SH_REDUCE_SET_DESC,
};

const CS: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;

/// 预滤波逐级采样数（mip 1..8）：锐利级样本多、粗糙级 lobe 接近半球，少也平滑。
pub(crate) const PREFILTER_SAMPLES: [u32; (IBL_CUBE_MIPS - 1) as usize] =
    [128, 96, 64, 48, 32, 24, 16, 8];
/// 预滤波 push 字节数（`PushPrefilter`：p f32 + sample_count u32）。
pub(crate) const PREFILTER_PUSH_SIZE: u32 = 8;

pub(crate) static SKY_CAPTURE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "ibl_sky_capture",
    shader: &shader_abi::SKY_CAPTURE,
    entries: &[c"cs_main"],
    sets: &[&IBL_CAPTURE_SET_DESC],
    push: None,
    color_formats: &[],
    depth_format: None,
};

pub(crate) static SH_PROJECT_PIPELINE: PipelineDesc = PipelineDesc {
    label: "ibl_sh_project",
    shader: &shader_abi::SH_PROJECT,
    entries: &[c"cs_main"],
    sets: &[&IBL_SH_PROJECT_SET_DESC],
    push: None,
    color_formats: &[],
    depth_format: None,
};

pub(crate) static SH_REDUCE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "ibl_sh_reduce",
    shader: &shader_abi::SH_REDUCE,
    entries: &[c"cs_main"],
    sets: &[&IBL_SH_REDUCE_SET_DESC],
    push: None,
    color_formats: &[],
    depth_format: None,
};

pub(crate) static SH_CHECK_PIPELINE: PipelineDesc = PipelineDesc {
    label: "ibl_sh_check",
    shader: &shader_abi::SH_CHECK,
    entries: &[c"cs_main"],
    sets: &[&IBL_SH_CHECK_SET_DESC],
    push: None,
    color_formats: &[],
    depth_format: None,
};

pub(crate) static GLOBAL_PROBE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "ibl_global_probe",
    shader: &shader_abi::GLOBAL_PROBE,
    entries: &[c"cs_main"],
    sets: &[&IBL_GLOBAL_PROBE_SET_DESC],
    push: None,
    color_formats: &[],
    depth_format: None,
};

pub(crate) static PREFILTER_PIPELINE: PipelineDesc = PipelineDesc {
    label: "ibl_prefilter",
    shader: &shader_abi::PREFILTER,
    entries: &[c"cs_main"],
    sets: &[&IBL_PREFILTER_SET_DESC],
    push: Some(PushRange {
        stages: CS,
        size: PREFILTER_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

pub(crate) static BRDF_LUT_PIPELINE: PipelineDesc = PipelineDesc {
    label: "ibl_brdf_lut",
    shader: &shader_abi::BRDF_LUT,
    entries: &[c"cs_main"],
    sets: &[&IBL_DFG_SET_DESC],
    push: None,
    color_formats: &[],
    depth_format: None,
};

/// 七条 IBL compute 管线（全非 `Option`，由 `IblGpu` 字段序保证先于布局销毁）。
pub(crate) struct IblPipelines {
    pub(crate) capture: ComputePipeline,
    pub(crate) sh_project: ComputePipeline,
    pub(crate) sh_reduce: ComputePipeline,
    pub(crate) sh_check: ComputePipeline,
    pub(crate) global_probe: ComputePipeline,
    pub(crate) prefilter: ComputePipeline,
    pub(crate) brdf_lut: ComputePipeline,
}

impl IblPipelines {
    pub(crate) fn new(ctx: &Context, internal: &SetLayouts) -> Result<Self> {
        Ok(Self {
            capture: ComputePipeline::new(ctx, &SKY_CAPTURE_PIPELINE, internal)?,
            sh_project: ComputePipeline::new(ctx, &SH_PROJECT_PIPELINE, internal)?,
            sh_reduce: ComputePipeline::new(ctx, &SH_REDUCE_PIPELINE, internal)?,
            sh_check: ComputePipeline::new(ctx, &SH_CHECK_PIPELINE, internal)?,
            global_probe: ComputePipeline::new(ctx, &GLOBAL_PROBE_PIPELINE, internal)?,
            prefilter: ComputePipeline::new(ctx, &PREFILTER_PIPELINE, internal)?,
            brdf_lut: ComputePipeline::new(ctx, &BRDF_LUT_PIPELINE, internal)?,
        })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        internal: &SetLayouts,
        overrides: &ShaderOverrides,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.capture.reload_if_affected(
            ctx,
            &SKY_CAPTURE_PIPELINE,
            internal,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.sh_project.reload_if_affected(
            ctx,
            &SH_PROJECT_PIPELINE,
            internal,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.sh_reduce.reload_if_affected(
            ctx,
            &SH_REDUCE_PIPELINE,
            internal,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.sh_check.reload_if_affected(
            ctx,
            &SH_CHECK_PIPELINE,
            internal,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.global_probe.reload_if_affected(
            ctx,
            &GLOBAL_PROBE_PIPELINE,
            internal,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.prefilter.reload_if_affected(
            ctx,
            &PREFILTER_PIPELINE,
            internal,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.brdf_lut.reload_if_affected(
            ctx,
            &BRDF_LUT_PIPELINE,
            internal,
            overrides,
            dirty,
            rebuilt,
        )
    }
}
