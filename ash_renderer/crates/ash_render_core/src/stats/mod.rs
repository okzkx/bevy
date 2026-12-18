//! 运行时读数：GPU 计时（`gpu_timer`）、帧样本账（`perf_ledger`）、管线逐段追踪
//! （`frame_trace` / `prepared`）、监控历史（`monitor_history`）、egui pass 计时。
//! 供 overlay 监控页与 BRP 读取，不参与渲染本身。

pub mod egui_pass_timing;
pub mod frame_stages;
pub mod frame_trace;
pub mod gpu_timer;
pub mod monitor_history;
pub mod perf_ledger;
pub mod prepared;
pub mod shader_reload_state;
