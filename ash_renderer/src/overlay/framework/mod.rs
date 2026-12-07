//! overlay 框架："怎么跑"——egui 状态与 pass（[`ui`]）、输入桥（[`egui_input`]）、
//! 绘制段（[`paint`]：图集镜像/顶点环/`paint_overlay`）。窗口内容"画什么"
//! 在 [`crate::overlay::tool_window`] 与 [`crate::overlay::widgets`]。

pub(super) mod egui_input;
pub(super) mod paint;
pub(super) mod ui;
