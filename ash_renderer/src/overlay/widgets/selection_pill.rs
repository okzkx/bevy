//! 左下角选中对象快捷浮动条：当有选中对象且工具窗口隐藏或未停留在实体树页时出现，
//! 显示名称并提供「查看属性」「聚焦 (F)」「×」三个零干扰快捷操作（D4 非侵入式联动）。

/// 左下角浮动条单帧用户动作。
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::overlay) struct SelectionPillAction {
    pub(in crate::overlay) open_entity_tree: bool,
    pub(in crate::overlay) focus_camera: bool,
    pub(in crate::overlay) clear_selection: bool,
}

/// 选中对象快捷浮动条（画在 `Order::Foreground`，交互点击走指针仲裁保护不穿透到 3D）。
pub(in crate::overlay) struct SelectionPill<'a> {
    pub(in crate::overlay) ctx: &'a egui::Context,
    pub(in crate::overlay) label: &'a str,
}

impl SelectionPill<'_> {
    pub(in crate::overlay) fn show(&self) -> SelectionPillAction {
        let mut action = SelectionPillAction::default();
        egui::Area::new(egui::Id::new("selection_quick_pill"))
            .anchor(egui::Align2::LEFT_BOTTOM, [16.0, -16.0])
            .order(egui::Order::Foreground)
            .show(self.ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.strong(format!("已选：{}", self.label));
                        if ui.small_button("查看属性").clicked() {
                            action.open_entity_tree = true;
                        }
                        if ui.small_button("聚焦 (F)").clicked() {
                            action.focus_camera = true;
                        }
                        if ui.small_button("×").clicked() {
                            action.clear_selection = true;
                        }
                    });
                });
            });
        action
    }
}
