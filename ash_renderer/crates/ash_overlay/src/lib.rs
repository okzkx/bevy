//! 极薄视口内空间 HUD 层：egui 裸接 ash，自含插件。
//!
//! **步骤 18 收口边界**：原 16 页窗口内工具面板（`tool_window/`）已 100% 迁出至独立外置编辑器
//! （`agy-scenes` / Ash Editor，经 BRP JSON-RPC 2.0 操控）。本包仅保留 4 个与 3D 视口精确像素
//! 空间强耦合的非交互式叠加件：
//!
//! | 子模块 | 职责 |
//! |---|---|
//! | [`framework`] | 极简框架：egui Context / 字体 / 变更门控 pass + 顶点环绘制桥（[`paint_overlay`]） |
//! | [`widgets`] | 四项视口 HUD：右上角坐标盘、3D 光源 2D 徽标与点选命中区、远程虚拟光标、右下角资产加载提示 |
//!
//! 本包零交互式窗口、零文本输入框、零 `ash::vk` 依赖，不拦截任何鼠标或键盘输入。

mod framework;
mod widgets;

pub use framework::ui::OverlayPlugin;

pub use framework::paint::{paint_overlay, OverlayLogState, PaintOverlayCtx, UiDrawData};
