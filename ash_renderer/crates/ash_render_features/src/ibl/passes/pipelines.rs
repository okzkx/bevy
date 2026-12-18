//! IBL 七条内部 compute 管线配方与非 `Option` 管线族封装。

use ash_render_core::error::Result;
use ash_render_core::core::binding::pipeline_layout::PipelineDesc;
use ash_render_core::core::binding::set_layout::SetLayouts;
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::compute::ComputePipeline;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;

use super::super::resources::{
    IBL_CAPTURE_SET_DESC, IBL_CUBE_MIPS, IBL_DFG_SET_DESC, IBL_GLOBAL_PROBE_SET_DESC,
    IBL_PREFILTER_SET_DESC, IBL_SH_CHECK_SET_DESC, IBL_SH_PROJECT_SET_DESC, IBL_SH_REDUCE_SET_DESC,
};

/// 预滤波逐级采样数（mip 1..8）：锐利级样本多、粗糙级 lobe 接近半球，少也平滑。
pub(crate) const PREFILTER_SAMPLES: [u32; (IBL_CUBE_MIPS - 1) as usize] =
    [128, 96, 64, 48, 32, 24, 16, 8];
/// 预滤波 push 字节数（`PushPrefilter`：p f32 + sample_count u32）。
pub(crate) const PREFILTER_PUSH_SIZE: u32 = 8;

pub(crate) static SKY_CAPTURE_PIPELINE: PipelineDesc = PipelineDesc::compute(
    "ibl_sky_capture",
    "sky_capture",
    &[&IBL_CAPTURE_SET_DESC],
    0,
);

pub(crate) static SH_PROJECT_PIPELINE: PipelineDesc = PipelineDesc::compute(
    "ibl_sh_project",
    "sh_project",
    &[&IBL_SH_PROJECT_SET_DESC],
    0,
);

pub(crate) static SH_REDUCE_PIPELINE: PipelineDesc = PipelineDesc::compute(
    "ibl_sh_reduce",
    "sh_reduce",
    &[&IBL_SH_REDUCE_SET_DESC],
    0,
);

pub(crate) static SH_CHECK_PIPELINE: PipelineDesc = PipelineDesc::compute(
    "ibl_sh_check",
    "sh_check",
    &[&IBL_SH_CHECK_SET_DESC],
    0,
);

pub(crate) static GLOBAL_PROBE_PIPELINE: PipelineDesc = PipelineDesc::compute(
    "ibl_global_probe",
    "global_probe",
    &[&IBL_GLOBAL_PROBE_SET_DESC],
    0,
);

pub(crate) static PREFILTER_PIPELINE: PipelineDesc = PipelineDesc::compute(
    "ibl_prefilter",
    "prefilter",
    &[&IBL_PREFILTER_SET_DESC],
    PREFILTER_PUSH_SIZE,
);

pub(crate) static BRDF_LUT_PIPELINE: PipelineDesc = PipelineDesc::compute(
    "ibl_brdf_lut",
    "brdf_lut",
    &[&IBL_DFG_SET_DESC],
    0,
);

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
    pub(crate) fn new(
        ctx: &Context,
        internal: &SetLayouts,
        shaders: &ShaderLibrary,
    ) -> Result<Self> {
        Ok(Self {
            capture: ComputePipeline::new(ctx, &SKY_CAPTURE_PIPELINE, internal, shaders)?,
            sh_project: ComputePipeline::new(ctx, &SH_PROJECT_PIPELINE, internal, shaders)?,
            sh_reduce: ComputePipeline::new(ctx, &SH_REDUCE_PIPELINE, internal, shaders)?,
            sh_check: ComputePipeline::new(ctx, &SH_CHECK_PIPELINE, internal, shaders)?,
            global_probe: ComputePipeline::new(ctx, &GLOBAL_PROBE_PIPELINE, internal, shaders)?,
            prefilter: ComputePipeline::new(ctx, &PREFILTER_PIPELINE, internal, shaders)?,
            brdf_lut: ComputePipeline::new(ctx, &BRDF_LUT_PIPELINE, internal, shaders)?,
        })
    }

    pub(crate) fn reload_if_affected(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        r.compute(&mut self.capture, &SKY_CAPTURE_PIPELINE)?;
        r.compute(&mut self.sh_project, &SH_PROJECT_PIPELINE)?;
        r.compute(&mut self.sh_reduce, &SH_REDUCE_PIPELINE)?;
        r.compute(&mut self.sh_check, &SH_CHECK_PIPELINE)?;
        r.compute(&mut self.global_probe, &GLOBAL_PROBE_PIPELINE)?;
        r.compute(&mut self.prefilter, &PREFILTER_PIPELINE)?;
        r.compute(&mut self.brdf_lut, &BRDF_LUT_PIPELINE)?;
        Ok(())
    }
}
