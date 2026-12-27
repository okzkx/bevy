//! SSAO 资源层：半/全分辨率 AO 目标、1×1 白 dummy、描述符集与两条 compute 管线。

pub(crate) mod pipelines;
pub(crate) mod targets;

pub(crate) use pipelines::{
    SsaoPipelines, SSAO_DENOISE_PIPELINE, SSAO_PIPELINE, SSAO_UPSAMPLE_PIPELINE,
};
pub(crate) use targets::{SsaoTargets, SSAO_SAMPLE_SET_DESC, SSAO_STORAGE_SET_DESC};
