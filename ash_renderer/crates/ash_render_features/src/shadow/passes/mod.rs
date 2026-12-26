//! 阴影执行层：命令组装 compute、深度光栅化 pass、全屏屏幕阴影遮罩、调度器与三枚独立渲染通道。

pub mod cull_build;
pub mod depth_pass;
pub mod scheduler;
pub mod screen_shadow;
pub(crate) mod shadow_command_pass;
pub(crate) mod shadow_depth_pass;
pub(crate) mod shadow_screen_render_pass;

pub use self::cull_build::{ShadowBuildParams, ShadowBuildPass};
pub(crate) use self::cull_build::SHADOW_BUILD_PIPELINE;
pub use self::depth_pass::{ShadowPipeline, ShadowWriteDraw};
pub use self::depth_pass::{SHADOW_WRITE_MASK_PIPELINE, SHADOW_WRITE_PIPELINE};
pub(crate) use self::scheduler::ShadowDepthDraw;
pub use self::scheduler::{
    ShadowCacheCommit, ShadowCacheState, ShadowCacheStats, ShadowScheduleDecision,
    ShadowScheduleInput,
};
pub use self::screen_shadow::{ScreenShadowDraw, ScreenShadowPass, ScreenShadowRtBindings};
pub(crate) use self::screen_shadow::{
    SCREEN_SHADOW_PIPELINE, SCREEN_SHADOW_RT_PIPELINE, SHADOW_DENOISE_H_PIPELINE,
    SHADOW_DENOISE_V_PIPELINE,
};
pub use self::shadow_command_pass::ShadowCommandPass;
pub use self::shadow_depth_pass::ShadowDepthPass;
pub use self::shadow_screen_render_pass::ShadowScreenRenderPass;
