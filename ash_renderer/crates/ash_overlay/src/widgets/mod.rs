//! overlay 视口内空间 HUD 套件（纯显示、零交互窗口、零独立渲染路径）：
//! - `axis_gizmo`：右上角相机与太阳方向双坐标盘
//! - `light_badges`：3D 世界光源的 2D 屏幕徽标与点选命中区
//! - `virtual_cursor`：最顶层远程虚拟鼠标 2D 光标
//! - `asset_load_popup`：右下角资产流式加载轻提示

pub(super) mod asset_load_popup;
pub(super) mod axis_gizmo;
pub(super) mod light_badges;
pub(super) mod virtual_cursor;
