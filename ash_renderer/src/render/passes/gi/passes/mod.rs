//! GI 执行层：按帧内顺序拆分的 6 组独立 pass 录制束 + 帧录制 [`frame_draw`] + 统一调度 [`scheduler`] + 两枚独立渲染通道。

pub mod debug_view;
pub mod emissive;
pub mod estimation;
pub mod frame_draw;
pub(crate) mod gi_debug_view_pass;
pub(crate) mod gi_main_pass;
pub mod scheduler;
pub mod screen_chain;
pub mod world_filter;
pub mod world_prep;

pub use debug_view::{GI_VIEW_PUSH_SIZE, VOXEL_WIRE_PUSH_SIZE};
pub use emissive::{GI_EMISSIVE_PLAN_PUSH_SIZE, GI_LIGHT_SAMPLING_PUSH_SIZE};
pub use gi_debug_view_pass::GiDebugViewPass;
pub use gi_main_pass::GiMainPass;
pub use scheduler::{GiEmissiveIncrement, GiFrameState, GiPrepareContext};
pub use screen_chain::{
    GI_DENOISE_PUSH_SIZE, GI_SCREEN_GATHER_PUSH_SIZE, GI_SCREEN_GUIDE_PUSH_SIZE,
    GI_SCREEN_TEMPORAL_PUSH_SIZE, GI_UPSAMPLE_PUSH_SIZE,
};
pub use world_filter::{GI_SPATIAL_FILTER_PUSH_SIZE, GI_TEMPORAL_FILTER_PUSH_SIZE};
pub use world_prep::GI_ALLOC_PUSH_SIZE;
