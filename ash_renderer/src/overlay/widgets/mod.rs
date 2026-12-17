//! overlay 屏幕空间 widget：非窗口的叠加件（坐标轴指示器、加载弹窗、虚拟鼠标光标）。与
//! [`crate::overlay::tool_window`] 同属业务侧，纯 egui 形状、零独立渲染路径。

pub(super) mod asset_load_popup;
pub(super) mod axis_gizmo;
pub(super) mod light_badges;
pub(super) mod selection_pill;
pub(super) mod virtual_cursor;
