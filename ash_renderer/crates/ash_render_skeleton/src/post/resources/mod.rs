//! 后处理 GPU 目标、描述符集与全套管线资源层（零死 `Resource`，复用统一描述符池分配助手）。

pub(crate) mod bloom_targets;
pub(crate) mod color_scope_buffers;
pub(crate) mod exposure_buffers;
pub(crate) mod grading_targets;
pub(crate) mod pipelines;
pub(crate) mod smaa_targets;

pub(crate) use self::bloom_targets::{BloomTargets, BLOOM_TEX_SET_DESC};
pub use self::bloom_targets::BLOOM_UP_SET_DESC;
pub(crate) use self::color_scope_buffers::{
    ColorScopeBindings, ColorScopeTargets, COLOR_SCOPE_SET_DESC,
};
pub use self::color_scope_buffers::ColorScopeReader;
pub(crate) use self::exposure_buffers::{
    ExposureTargets, EXPOSURE_SET_DESC, EXPOSURE_STATE_SET_DESC,
};
pub(crate) use self::grading_targets::{ColorGradingTargets, COLOR_GRADING_SET_DESC};
pub(crate) use self::pipelines::{
    BloomPipelines, ColorScopePipelines, ExposurePipelines, PresentTonemapPipeline, SmaaPipelines,
    BLOOM_DOWN_PIPELINE, BLOOM_PREFILTER_PIPELINE, BLOOM_UP_PIPELINE, COLOR_SCOPE_PIPELINE,
    EXPOSURE_ADAPT_PIPELINE, EXPOSURE_MEASURE_PIPELINE, SMAA_BLEND_PIPELINE, SMAA_EDGE_PIPELINE,
    SMAA_NEIGHBORHOOD_PIPELINE,
};
pub use self::pipelines::PRESENT_TONEMAP_PIPELINE;
pub(crate) use self::smaa_targets::{SmaaTargets, SMAA_A_SET_DESC, SMAA_B_SET_DESC};
