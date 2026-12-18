//! 3D 调试绘制与选中描边管线及录制束子模块。

pub(crate) mod debug_line_pipeline;
pub(crate) mod outline_pipeline;

pub use self::debug_line_pipeline::DebugLineDraw;
pub(crate) use self::debug_line_pipeline::{
    pack_debug_line_push, DebugLinePipeline, DEBUG_LINE_PIPELINE,
};
pub use self::outline_pipeline::{compute_outline_scissor, OutlineFrameDraw};
pub(crate) use self::outline_pipeline::{
    pack_outline_composite_push, pack_outline_mask_push, OutlineCompositePipeline,
    OutlineMaskPipeline, OUTLINE_COMPOSITE_PIPELINE, OUTLINE_MASK_PIPELINE,
};
