//! SSAO 录制与调度层：帧录制束与备料打包。

pub(crate) mod frame_draw;
pub(crate) mod scheduler;

pub use frame_draw::SsaoFrameDraw;
pub use scheduler::SsaoPrepareInput;
