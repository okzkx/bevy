//! ash 帧循环模块：一次 update = 一帧——处理 resize → 等帧槽空出 → acquire →
//! 组装 DrawList → 帧槽 UBO 与环写入 → compute 段 dispatch 与诊断回读 →
//! overlay 绘制 → 录制并提交 → present。系统本体在 [`draw_frame`]；参数束在 [`frame_input`]，
//! 各族准备单元在 [`prepare`]，资源内聚在各模块。
//!
//! 系统注册与禁渲染补位在 [`super`]（AshDriverPlugin），初始化与拆除链在
//! [`super::vulkan_lifecycle`]。调度、帧槽与错误分流的细节见 [`draw_frame`] 模块文档。

mod draw_frame;
mod feature_stage;
pub(in crate::driver) mod frame_input;
pub(in crate::driver) mod prepare;
mod scene_stage;
mod stage_state;
mod submit_stage;

/// 帧循环系统经本模块重导出（`crate::driver` 再重导出给 upload 排序引用）。
pub(crate) use self::draw_frame::draw_frame;
