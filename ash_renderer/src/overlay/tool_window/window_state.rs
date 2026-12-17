//! 工具窗口的跨帧导航状态与防抖落盘（当前页、分组折叠态、显隐与几何）。

use ash_macros::system;
use bevy::prelude::*;

use crate::scene::{PickClickSettings, SelectedEntity};

use super::nav::{ToolPage, GROUPS};
use super::saved_ui_state;

/// 工具窗口的导航状态：当前页、各分组折叠态、显隐与上次落盘的窗口几何。
#[derive(Resource)]
pub(in crate::overlay) struct ToolWindowState {
    pub(super) page: ToolPage,
    pub(super) group_open: [bool; GROUPS.len()],
    /// F1 显隐；隐藏时 framework pass 仍跑，但本窗口不建。
    pub(super) visible: bool,
    /// 上次落盘/上次观察到窗口位置与尺寸（points）。
    pub(super) saved_pos: [f32; 2],
    pub(super) saved_size: [f32; 2],
    dirty: bool,
    last_save: Option<std::time::Instant>,
}

impl Default for ToolWindowState {
    fn default() -> Self {
        Self {
            page: ToolPage::Pipeline,
            group_open: [true; GROUPS.len()],
            visible: true,
            saved_pos: [12.0, 12.0],
            saved_size: [900.0, 640.0],
            dirty: false,
            last_save: None,
        }
    }
}

impl ToolWindowState {
    /// 启动时读回上次的 UI 状态；文件缺失/损坏就用默认值。
    pub(super) fn loaded() -> Self {
        let mut state = Self::default();
        if let Some(saved) = saved_ui_state::load() {
            state.page = saved.page;
            for (slot, open) in state.group_open.iter_mut().zip(saved.group_open) {
                *slot = open;
            }
            state.visible = saved.visible;
            state.saved_pos = saved.pos;
            state.saved_size = saved.size;
        }
        state
    }

    pub(super) fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// 窗口几何变化 → 记脏；尺寸按最小尺寸夹住，避免把折叠态写坏。
    pub(super) fn note_rect(&mut self, rect: egui::Rect) {
        let pos = [rect.min.x, rect.min.y];
        let size = [rect.width().max(420.0), rect.height().max(240.0)];
        let pos_changed =
            (pos[0] - self.saved_pos[0]).abs() > 0.5 || (pos[1] - self.saved_pos[1]).abs() > 0.5;
        let size_changed = (size[0] - self.saved_size[0]).abs() > 0.5
            || (size[1] - self.saved_size[1]).abs() > 0.5;
        if pos_changed {
            self.saved_pos = pos;
            self.dirty = true;
        }
        if size_changed {
            self.saved_size = size;
            self.dirty = true;
        }
    }

    fn save_now(&mut self) {
        saved_ui_state::save(
            self.page.persist_key(),
            &self.group_open,
            self.visible,
            self.saved_pos,
            self.saved_size,
        );
        self.dirty = false;
        self.last_save = Some(std::time::Instant::now());
    }

    /// 变更后节流保存（~400 ms），拖拽/改尺寸期间不每帧写盘。
    pub(super) fn maybe_save(&mut self) {
        if !self.dirty {
            return;
        }
        let due = self
            .last_save
            .is_none_or(|last| last.elapsed() >= std::time::Duration::from_millis(400));
        if due {
            self.save_now();
        }
    }
}

/// `run_if` 门控：仅当工具窗口可见且当前停留在实体层级树页时返回 `true`，
/// 避免隐藏或停留在其他页时每帧运行 `&mut World` 独占采集与全树重建。
pub(in crate::overlay) fn entity_tree_page_active(tool: Option<Res<ToolWindowState>>) -> bool {
    tool.is_some_and(|s| s.visible && s.page == ToolPage::EntityTree)
}

/// D4 可选自动切页系统（排在 `maintain_entity_tree` 之前，确保切页同帧即刻展开树并采齐属性）：
/// 默认关闭（`auto_switch_entity_tree = false`），仅当用户显式开启且产生新的 3D 点选命中时，
/// 才自动展开工具窗口并切至实体层级树页。
#[system]
pub(in crate::overlay) fn sync_auto_switch_entity_tree(
    selected: Res<SelectedEntity>,
    pick_settings: Res<PickClickSettings>,
    mut tool_state: Option<ResMut<ToolWindowState>>,
    mut last_pick_seq: Local<u64>,
) {
    let seq = selected.viewport_pick_seq();
    if seq == *last_pick_seq {
        return;
    }
    *last_pick_seq = seq;
    if !pick_settings.auto_switch_entity_tree || selected.is_empty() {
        return;
    }
    if let Some(tool) = tool_state.as_deref_mut() {
        let need_switch = !tool.visible || tool.page != ToolPage::EntityTree;
        if need_switch {
            tool.visible = true;
            tool.page = ToolPage::EntityTree;
            tool.mark_dirty();
        }
    }
}
