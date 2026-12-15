//! 阴影执行层：命令组装 compute、深度光栅化 pass 与调度/帧录制束。

pub mod cull_build;
pub mod depth_pass;
pub mod scheduler;

pub use self::cull_build::{ShadowBuildParams, ShadowBuildPass};
pub(crate) use self::cull_build::SHADOW_BUILD_PIPELINE;
pub use self::depth_pass::{ShadowPipeline, ShadowWriteDraw};
pub(crate) use self::depth_pass::{SHADOW_WRITE_MASK_PIPELINE, SHADOW_WRITE_PIPELINE};
pub use self::scheduler::{
    ShadowCacheState, ShadowCacheStats, ShadowFrameDraw, ShadowPasses, ShadowScheduleDecision,
    ShadowScheduleInput,
};
