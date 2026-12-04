//! 帧循环的诊断与记账：CPU/GPU 分段计时与跨帧日志去重。只进计量与日志，
//! 不参与任何绘制控制。

mod logs;
mod stopwatch;

pub(in crate::driver) use self::logs::FrameLogs;
pub(in crate::driver) use self::stopwatch::FrameStopwatch;
