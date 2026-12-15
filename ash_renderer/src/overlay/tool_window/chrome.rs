//! 工具窗口外壳：固定左侧导航栏 + 右侧滚动页面内容区。

use super::nav::{show_nav, ToolPage};
use super::window_state::ToolWindowState;

/// 左侧导航栏宽度（points）。
const NAV_WIDTH: f32 = 150.0;

/// 工具窗口外壳的一次构建输入：[`super::params::ToolWindowParams::show`] 每帧组好，页面内容由
/// `show` 的闭包按页分发。
pub(super) struct ToolWindow<'a> {
    pub(super) ctx: &'a egui::Context,
    pub(super) state: &'a mut ToolWindowState,
}

impl ToolWindow<'_> {
    /// 画窗口与左导航，返回（闭包请求跳转到的页, 窗口 rect）。
    pub(super) fn show(
        self,
        title: &str,
        page_ui: impl FnOnce(&mut egui::Ui, ToolPage) -> ToolPage,
    ) -> (ToolPage, Option<egui::Rect>) {
        let Self { ctx, state } = self;
        let mut target = state.page;
        let response = egui::Window::new(title)
            .id(egui::Id::new("工具窗口"))
            .default_open(true)
            .default_pos(egui::pos2(state.saved_pos[0], state.saved_pos[1]))
            .default_size(egui::vec2(state.saved_size[0], state.saved_size[1]))
            .min_size(egui::vec2(420.0, 240.0))
            .resizable(true)
            .show(ctx, |ui| {
                let height = ui.available_height();
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(NAV_WIDTH, height),
                        egui::Layout::top_down_justified(egui::Align::Min),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("工具窗口导航")
                                .auto_shrink([false, false])
                                .show(ui, |ui| show_nav(ui, state));
                        },
                    );
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.heading(state.page.title());
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .id_salt(("工具窗口页面", state.page))
                            .auto_shrink([false, false])
                            // 限定页面的可视高度，内容超出时出现滚动区；
                            // 不设上限时竖直 Ui 会把内容撑开、窗口只裁剪不滚动。
                            .max_height(height - 40.0)
                            .show(ui, |ui| target = page_ui(ui, state.page));
                    });
                });
            });
        (target, response.map(|response| response.response.rect))
    }
}
