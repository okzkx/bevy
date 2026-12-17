//! 实体层级树页：左栏层级树（视口裁剪渲染）+ 右栏属性区（组件清单、贴图预览、Transform 编辑）。

mod details;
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

use crate::scene::{SelectedEntity, SelectionSource, TransformEdit};

use inspector::show_details_panel;
use tree_state::TreeRow;

/// 左栏层级树宽度（points）。
const TREE_WIDTH: f32 = 240.0;
/// 每层缩进宽度（points）。
const ROW_INDENT: f32 = 14.0;

/// 层级树页的一次构建输入：框架 pass 每帧组好。
pub(in crate::overlay) struct EntityTreePage<'a> {
    /// 点选状态（资源借用，点选就地落账）。
    pub(in crate::overlay) selected: &'a mut SelectedEntity,
    /// 树拍平缓存：维护系统产，pass 只读行切片；展开/收起写回。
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
                |ui| show_tree(ui, selected, state),
            );
            ui.separator();
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), height),
                egui::Layout::top_down_justified(egui::Align::Min),
                |ui| show_details_panel(ui, details, previews, selected, drag),
            )
            .inner
        })
        .inner
    }
}

/// 左栏：计数行 + 拍平行数组的视口裁剪渲染（`show_rows` 只构建可见行，
/// 与实体总数解耦），展开/收起写回展开态账。
fn show_tree(ui: &mut egui::Ui, selected: &mut SelectedEntity, state: &mut EntityTreeState) {
    ui.monospace(format!("相关 {} / 全部 {}", state.relevant, state.total));
    let row_height = ui
        .spacing()
        .interact_size
        .y
        .max(ui.text_style_height(&egui::TextStyle::Monospace));
    let mut toggles: Vec<Entity> = Vec::new();
    egui::ScrollArea::vertical()
        .id_salt("实体层级树")
        .max_height(ui.available_height())
        .show_rows(ui, row_height, state.rows.len(), |ui, range| {
            for TreeRow {
                entity,
                depth,
                label,
                has_children,
                expanded,
            } in &state.rows[range]
            {
                let is_selected = selected.entity() == Some(*entity);
                ui.horizontal(|ui| {
                    ui.set_height(row_height);
                    ui.add_space(*depth as f32 * ROW_INDENT);
                    if *has_children {
                        let arrow = if *expanded { "▼ " } else { "▶ " };
                        if ui
                            .selectable_label(is_selected, format!("{arrow}{label}"))
                            .clicked()
                        {
                            selected.select_entity(*entity, None, SelectionSource::EntityTree);
                            toggles.push(*entity);
                        }
                    } else if ui.selectable_label(is_selected, label).clicked() {
                        selected.select_entity(*entity, None, SelectionSource::EntityTree);
                    }
                });
            }
        });
    for entity in toggles {
        state.toggle_expanded(entity);
    }
}
