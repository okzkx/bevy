//! overlay 极简框架：egui Context / 变更门控 HUD pass（[`ui`]）与绘制段（[`paint`]）。
//! 绘制内容全部位于 [`crate::widgets`]（4 项纯显示视口内空间叠加件）。

pub(super) mod paint;
pub(super) mod ui;
