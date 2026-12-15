//! 屏幕空间反射录制与调度层：零堆分配步进/解析录制束、三步整段录制束与帧备料调度。

pub(crate) mod frame_draw;
pub(crate) mod scheduler;
pub(crate) mod ssr_draw;

pub use frame_draw::ReflectionFrameDraw;
pub use scheduler::{ReflectionPrepareInput, ReflectionPrepared, ReflectionSubmitted};
