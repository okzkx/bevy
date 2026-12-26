//! BRP 全帧对账与监控方法族：编辑器聚合快照（[`editor_snapshot`]）、管线阶段轨迹
//! （[`pipeline_trace`]）、环与常驻表对账（[`ring_census`]）、性能读数（[`perf`]）、
//! 持续监控与历史曲线（[`monitor`]）、布局契约清单（[`layout_contract`]）、
//! LDR 帧取证读回（[`frame_dump`]）与着色器热重载（[`shader_reload`]）。

pub(crate) mod editor_snapshot;
pub(crate) mod frame_dump;
pub(crate) mod layout_contract;
pub(crate) mod monitor;
pub(crate) mod perf;
pub(crate) mod pipeline_trace;
pub(crate) mod ring_census;
pub(crate) mod shader_reload;
