//! 透明层执行层：collect/sort/gather 三条 compute 管线、前向混合图形管线与统一帧录制束。

pub mod frame_draw;
pub mod transparent_passes;
pub mod transparent_pipeline;

pub(crate) use self::frame_draw::TransparentForwardTargets;
pub use self::frame_draw::TransparentFrame;
pub use self::transparent_passes::TransparentPasses;
pub(crate) use self::transparent_passes::{
    TRANSPARENT_COLLECT_PIPELINE, TRANSPARENT_GATHER_PIPELINE, TRANSPARENT_SORT_PIPELINE,
};
pub use self::transparent_pipeline::TransparentPipeline;
pub(crate) use self::transparent_pipeline::TRANSPARENT_FORWARD_PIPELINE;
