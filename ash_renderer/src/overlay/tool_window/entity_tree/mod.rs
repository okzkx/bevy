//! 实体层级树页：左栏层级树（搜索/分类筛选、3D 点选自动展开滚动定位、视口裁剪渲染）+
//! 右栏属性区（材质/光源卡片、GPU 渲染资源只读检查器、Transform 编辑、组件反射清单）。

mod details;
mod gpu_inspector;
mod inspector;
mod thumbnails;
mod tree_state;

pub(in crate::overlay) use details::{collect_selected_details, SelectedDetails};
pub(in crate::overlay) use inspector::TransformDragCache;
pub(in crate::overlay) use thumbnails::{TexturePreviewHandles, TextureThumbnails};
pub(in crate::overlay) use tree_state::{
    add_tree_dirty_observers, maintain_entity_tree, EntityTreeState,
};

use bevy::prelude::*;

use crate::render::OutlineSettings;
use crate::scene::{
    CameraFocusRequest, PickClickSettings, SelectedEntity, SelectionSource, TransformEdit,
};

use inspector::show_details_panel;
use tree_state::{EntityTreeFilter, TreeRow};

/// 左栏层级树宽度（points）。
const TREE_WIDTH: f32 = 264.0;
/// 每层缩进宽度（points）。
const ROW_INDENT: f32 = 14.0;

/// 层级树页的一次构建输入：框架 pass 每帧组好。
pub(in crate::overlay) struct EntityTreePage<'a> {
    /// 点选状态（资源借用，点选就地落账）。
    pub(in crate::overlay) selected: &'a mut SelectedEntity,
    /// 点选联动设置（是否 3D 点选自动切到实体树）。
    pub(in crate::overlay) pick_settings: &'a mut PickClickSettings,
    /// 选中描边开关（方便在实体树页直接开关描边对照）。
    pub(in crate::overlay) outline: &'a mut OutlineSettings,
    /// 相机聚焦请求（点击「聚焦 (F)」按钮或双击节点触发）。
    pub(in crate::overlay) focus_request: &'a mut CameraFocusRequest,
    /// 树拍平缓存：维护系统产，pass 只读行切片；展开/收起与搜索筛选写回。
    pub(in crate::overlay) state: &'a mut EntityTreeState,
    /// 属性区快照（采集系统产）。
    pub(in crate::overlay) details: &'a SelectedDetails,
    /// 贴图预览句柄缓存（UI 侧首见建句柄，采集侧按快照收缩）。
    pub(in crate::overlay) previews: &'a mut TexturePreviewHandles,
    /// 旋转拖拽缓存（拖拽期内冻结欧拉表示分支）。
    pub(in crate::overlay) drag: &'a mut TransformDragCache,
}

impl EntityTreePage<'_> {
    /// 面板本体：左树右属性两栏。返回一次 Transform 编辑（有拖改时），
    /// 由 pass 落进编辑队列——本函数不碰写路径（展开态账与本缓存除外）。
    pub(in crate::overlay) fn show(self, ui: &mut egui::Ui) -> Option<(Entity, TransformEdit)> {
        let Self {
            selected,
            pick_settings,
            outline,
            focus_request,
            state,
            details,
            previews,
            drag,
        } = self;
        let height = ui.available_height();
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(TREE_WIDTH, height),
                egui::Layout::top_down_justified(egui::Align::Min),
                |ui| show_tree(ui, selected, pick_settings, outline, focus_request, state),
            );
            ui.separator();
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), height),
                egui::Layout::top_down_justified(egui::Align::Min),
                |ui| show_details_panel(ui, details, previews, selected, drag, focus_request),
            )
            .inner
        })
        .inner
    }
}

/// 左栏：联动开关 + 搜索筛选栏 + 拍平行数组的视口裁剪渲染（`show_rows` 只构建可见行，
/// 与实体总数解耦），展开/收起写回展开态账。
fn show_tree(
    ui: &mut egui::Ui,
    selected: &mut SelectedEntity,
    pick_settings: &mut PickClickSettings,
    outline: &mut OutlineSettings,
    focus_request: &mut CameraFocusRequest,
    state: &mut EntityTreeState,
) {
    // —— 顶栏：点选联动与描边快捷开关 ——
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut pick_settings.auto_switch_entity_tree, "点选自动切页");
        ui.checkbox(&mut outline.enabled, "描边");
    });

    // —— 搜索框（实时过滤名称或实体编号）——
    ui.horizontal(|ui| {
        let edit_resp = ui.add(
            egui::TextEdit::singleline(&mut state.search_query)
                .desired_width(ui.available_width() - 26.0)
                .hint_text("搜名称 / #编号"),
        );
        if edit_resp.changed() {
            state.mark_dirty();
        }
        if !state.search_query.is_empty() && ui.small_button("×").clicked() {
            state.search_query.clear();
            state.mark_dirty();
        }
    });

    // —— 分类筛选按钮 ——
    ui.horizontal_wrapped(|ui| {
        for filter in EntityTreeFilter::ALL {
            if ui
                .selectable_label(state.filter == filter, filter.label())
                .clicked()
            {
                state.set_filter(filter);
            }
        }
    });

    // —— 计数行 ——
    if state.is_filtered() {
        ui.monospace(format!(
            "显示 {} / 匹配 {} / 相关 {}",
            state.rows.len(),
            state.matched,
            state.relevant
        ));
    } else {
        ui.monospace(format!("相关 {} / 全部 {}", state.relevant, state.total));
    }
    ui.separator();

    let row_height = ui
        .spacing()
        .interact_size
        .y
        .max(ui.text_style_height(&egui::TextStyle::Monospace));
    // ScrollArea::show_rows 在相邻行间会叠加 item_spacing.y，必须用完整行步长换算滚动偏移，
    // 否则在数百行树里目标行会落到视口下方。
    let row_step = row_height + ui.spacing().item_spacing.y;
    let avail_h = ui.available_height();
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt("实体层级树")
        .max_height(avail_h);
    if let Some(target_row) = state.scroll_to_row_index.take() {
        let offset = (target_row as f32 * row_step - avail_h * 0.4).max(0.0);
        scroll = scroll.vertical_scroll_offset(offset);
    }

    let mut toggles: Vec<Entity> = Vec::new();
    let filtered = state.is_filtered();
    scroll.show_rows(ui, row_height, state.rows.len(), |ui, range| {
        for TreeRow {
            entity,
            depth,
            label,
            has_children,
            expanded,
            direct_match,
        } in &state.rows[range]
        {
            let is_selected = selected.entity() == Some(*entity);
            ui.horizontal(|ui| {
                ui.set_height(row_height);
                ui.add_space(*depth as f32 * ROW_INDENT);
                if *has_children {
                    let arrow = if *expanded { "▼" } else { "▶" };
                    if !filtered && ui.small_button(arrow).clicked() {
                        toggles.push(*entity);
                    } else if filtered {
                        ui.weak(arrow);
                    }
                }
                let text = if *direct_match || is_selected {
                    egui::RichText::new(label)
                } else {
                    egui::RichText::new(label).weak()
                };
                let resp = ui.selectable_label(is_selected, text);
                if resp.clicked() {
                    selected.select_entity(*entity, None, SelectionSource::EntityTree);
                }
                if resp.double_clicked() {
                    selected.select_entity(*entity, None, SelectionSource::EntityTree);
                    focus_request.request();
                }
            });
        }
    });
    for entity in toggles {
        state.toggle_expanded(entity);
    }
}
