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

pub use gi_debug_view_pass::GiDebugViewPass;
pub use gi_main_pass::GiMainPass;
pub use scheduler::{GiEmissiveIncrement, GiFrameState, GiPrepareContext};
