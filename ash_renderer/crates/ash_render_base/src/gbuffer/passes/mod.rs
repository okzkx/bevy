//! G-buffer 执行层：不透明几何写入图形管线与 ④ 段录制束 [`GBufferFrameDraw`]。

pub mod frame_draw;
pub mod gbuffer_pipeline;

pub use self::frame_draw::GBufferFrameDraw;
pub use self::gbuffer_pipeline::GBufferPipeline;
