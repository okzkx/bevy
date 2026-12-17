//! 运行时读数：GPU 计时（`gpu_timer`）、帧样本账（`perf_ledger`）、管线逐段追踪
//! （`frame_trace` / `prepared`）、监控历史（`monitor_history`）、egui pass 计时。
//! 供 overlay 监控页与 BRP 读取，不参与渲染本身。

pub(super) mod egui_pass_timing;
pub(super) mod frame_stages;
pub(super) mod frame_trace;
pub(super) mod gpu_timer;
pub(super) mod monitor_history;
pub(super) mod perf_ledger;
pub(super) mod prepared;
pub(super) mod shader_reload_state;
