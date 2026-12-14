//! G-buffer：不透明物体写入的附件与写入管线。

pub mod gbuffer_gpu;
pub(crate) mod gbuffer_pipeline;
pub(crate) mod gbuffer_targets;

pub use self::gbuffer_gpu::{GBufferGpu, GBufferStage};
