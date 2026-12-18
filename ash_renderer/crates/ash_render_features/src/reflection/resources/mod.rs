//! 屏幕空间反射资源层：按分辨率比例重建的目标/历史/描述符集与四条管线族。

pub(crate) mod history;
pub(crate) mod pipelines;
pub(crate) mod targets;

pub(crate) use pipelines::{
    ReflectionPipelines, REFLECTION_COMPOSITE_PIPELINE, REFLECTION_COPY_PIPELINE, SSR_PIPELINE,
    SSR_PUSH_BYTES, SSR_RESOLVE_PIPELINE,
};
pub(crate) use targets::{
    ReflectionTargets, MARCH_SET_DESC, REFLECTION_SAMPLE_SET_DESC, RESOLVE_SET_DESC,
};
