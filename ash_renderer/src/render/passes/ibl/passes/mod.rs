//! IBL 管线与录制层：七条内部 compute 管线配方/实例与 ② 段烘焙录制束。

pub(crate) mod bake_draw;
pub(crate) mod pipelines;

pub use bake_draw::{IblBakeDraw, IblFrameDraw};
pub(crate) use pipelines::{
    IblPipelines, BRDF_LUT_PIPELINE, GLOBAL_PROBE_PIPELINE, PREFILTER_PIPELINE, SH_CHECK_PIPELINE,
    SH_PROJECT_PIPELINE, SH_REDUCE_PIPELINE, SKY_CAPTURE_PIPELINE,
};
