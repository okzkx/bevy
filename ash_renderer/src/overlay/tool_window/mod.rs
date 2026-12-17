//! overlay 业务——工具窗口：全部调试 UI 合并成一个窗口，左侧分组导航、
//! 右侧当前页内容。窗口默认展开在左上角，F1 显隐、F2 回渲染管线总览；坐标轴
//! 指示器不进本窗口，永远显示（[`crate::overlay::widgets::axis_gizmo`]）。
//!
//! 加新页 = 本目录独立子模块写页面 struct（`show(self, ui)` 只画内容，不建窗口）、
//! [`ToolPage`] 加一项并挂进 `nav::GROUPS`、[`ToolWindowParams::show_page`] 加一个分发分支。

pub(super) mod camera;
mod chrome;
pub(super) mod color;
mod common;
pub(super) mod culling;
pub(super) mod direct_light;
pub(super) mod entity_tree;
pub(super) mod frame_stats;
pub(super) mod gi;
pub(super) mod monitor;
mod nav;
mod params;
pub(super) mod pipeline_overview;
pub(super) mod post;
pub(super) mod ray_tracing;
pub(super) mod saved_ui_state;
pub(super) mod shading;
pub(super) mod shadow;
pub(super) mod sky;
pub(super) mod ssao;
pub(super) mod ssr;
mod window_state;

pub(in crate::overlay) use common::insert_tool_window_resources;
use common::{gib, mib};
pub(in crate::overlay) use nav::ToolPage;
pub(in crate::overlay) use params::ToolWindowParams;
pub(in crate::overlay) use window_state::{entity_tree_page_active, sync_auto_switch_entity_tree};
