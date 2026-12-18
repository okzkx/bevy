//! IBL 管线与录制层：七条内部 compute 管线配方/实例、纯 `Copy` 烘焙句柄束与 `PreCompute` 独立通道。

pub(crate) mod bake_draw;
pub(crate) mod ibl_pass;
pub(crate) mod pipelines;

pub use ibl_pass::IblBakePass;
pub(crate) use pipelines::{
    IblPipelines, BRDF_LUT_PIPELINE, GLOBAL_PROBE_PIPELINE, PREFILTER_PIPELINE, SH_CHECK_PIPELINE,
    SH_PROJECT_PIPELINE, SH_REDUCE_PIPELINE, SKY_CAPTURE_PIPELINE,
};
