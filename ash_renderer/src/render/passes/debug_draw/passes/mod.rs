//! 3D 调试绘制管线与录制束子模块。

pub(crate) mod debug_line_pipeline;

pub use self::debug_line_pipeline::DebugLineDraw;
pub(crate) use self::debug_line_pipeline::{
    pack_debug_line_push, DebugLinePipeline, DEBUG_LINE_PIPELINE,
};
