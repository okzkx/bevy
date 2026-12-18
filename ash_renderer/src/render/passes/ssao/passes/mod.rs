//! SSAO 录制与调度层：帧录制束、备料打包与独立渲染通道。

pub(crate) mod frame_draw;
pub(crate) mod scheduler;
pub(crate) mod ssao_pass;

pub use scheduler::SsaoPrepareInput;
pub use ssao_pass::SsaoPass;
