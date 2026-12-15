//! 阴影执行层：命令组装 compute、深度光栅化 pass、全屏屏幕阴影遮罩与调度/帧录制束。

pub mod cull_build;
pub mod depth_pass;
pub mod scheduler;
pub mod screen_shadow;

pub use self::cull_build::{ShadowBuildParams, ShadowBuildPass};
pub(crate) use self::cull_build::SHADOW_BUILD_PIPELINE;
pub use self::depth_pass::{ShadowPipeline, ShadowWriteDraw};
pub(crate) use self::depth_pass::{SHADOW_WRITE_MASK_PIPELINE, SHADOW_WRITE_PIPELINE};
pub use self::scheduler::{
    ShadowCacheState, ShadowCacheStats, ShadowFrameDraw, ShadowPasses, ShadowScheduleDecision,
    ShadowScheduleInput,
};
pub use self::screen_shadow::{ScreenShadowDraw, ScreenShadowPass, ScreenShadowRtBindings};
pub(crate) use self::screen_shadow::{
    SCREEN_SHADOW_PIPELINE, SCREEN_SHADOW_RT_PIPELINE, SHADOW_DENOISE_PIPELINE,
};
