//! 实体树选中态、拍平缓存与脏信号观测维护。

use std::collections::{HashMap, HashSet};

use bevy::{
    ecs::lifecycle::{DespawnEvent, InsertEvent, RemoveEvent},
    prelude::*,
};

use ash_macros::system;

use crate::scene::{EntityRow, SceneTreeIndex, SceneTreeNode, TREE_MAX_DEPTH};

/// 树内点选的实体。选中实体 despawn 后由详情区检空清账，
/// 不残留死引用；Transform 编辑以它为目标。
#[derive(Resource, Default)]
pub(in crate::overlay) struct SelectedEntity(pub(in crate::overlay) Option<Entity>);

/// 拍平树一行：等高行数组元素。`depth` 只用于缩进，`expanded` 在重建时
/// 从展开态账读出（行渲染不自持折叠状态）。
pub(super) struct TreeRow {
    pub(super) entity: Entity,
    pub(super) depth: usize,
    pub(super) label: String,
    pub(super) has_children: bool,
    pub(super) expanded: bool,
}

/// 树拍平缓存：展开状态自持 + 脏信号才重建。稳态每帧零重建，
/// egui pass 只读 [`EntityTreeState::rows`] 切片（`ScrollArea::show_rows`
/// 只构建视口内的行）——pass 成本与实体总数解耦。
#[derive(Resource)]
pub(in crate::overlay) struct EntityTreeState {
    pub(super) rows: Vec<TreeRow>,
    pub(super) relevant: usize,
    pub(super) total: usize,
    dirty: bool,
    /// 展开态账（按实体）：首次见到按默认（深度 < 2 展开）落账，之后跨重建保持。
    expanded: HashMap<Entity, bool>,
}

impl Default for EntityTreeState {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            relevant: 0,
            total: 0,
            dirty: true,
            expanded: HashMap::new(),
        }
    }
}

impl EntityTreeState {
    pub(super) fn toggle_expanded(&mut self, entity: Entity) {
        let open = self.expanded.entry(entity).or_insert(true);
        *open = !*open;
        self.dirty = true;
    }

    /// 重建拍平行数组：与 BRP `scene_tree` 共用 [`SceneTreeIndex`]，只收展开节点成等高行。
    fn rebuild(&mut self, rows: &Query<EntityRow>) {
        let index = SceneTreeIndex::build(rows);
        self.rows.clear();
        let mut seen: HashSet<Entity> = HashSet::new();
        for root in &index.roots {
            self.flatten_row(*root, 0, &index.nodes, &mut seen);
        }
        self.expanded.retain(|e, _| seen.contains(e));
        self.relevant = index.nodes.len();
        self.total = index.total;
    }

    fn flatten_row(
        &mut self,
        entity: Entity,
        depth: usize,
        nodes: &HashMap<Entity, SceneTreeNode>,
        seen: &mut HashSet<Entity>,
    ) {
        if depth > TREE_MAX_DEPTH || !seen.insert(entity) {
            return;
        }
        let Some(SceneTreeNode {
            label, children, ..
        }) = nodes.get(&entity)
        else {
            return;
        };
        let has_children = !children.is_empty();
        let expanded = if has_children {
            *self.expanded.entry(entity).or_insert(depth < 2)
        } else {
            false
        };
        self.rows.push(TreeRow {
            entity,
            depth,
            label: label.clone(),
            has_children,
            expanded,
        });
        if expanded {
            for &child in children {
                self.flatten_row(child, depth + 1, nodes, seen);
            }
        }
    }
}

/// 脏信号观测器：任一组件 Insert/Remove/Despawn 都可能改树形态，只置脏。
fn mark_tree_dirty<E: Event>(_: On<E>, st: Option<ResMut<EntityTreeState>>) {
    if let Some(mut st) = st {
        st.dirty = true;
    }
}

/// 注册树脏信号观测器：Insert/Remove/Despawn 三类生命周期事件各一份。
pub(in crate::overlay) fn add_tree_dirty_observers(app: &mut App) -> &mut App {
    app.add_observer(mark_tree_dirty::<InsertEvent>)
        .add_observer(mark_tree_dirty::<RemoveEvent>)
        .add_observer(mark_tree_dirty::<DespawnEvent>)
}

/// 树拍平维护系统（Update，仅在实体树页激活且脏时重建）。
#[system]
pub(in crate::overlay) fn maintain_entity_tree(
    mut st: ResMut<EntityTreeState>,
    rows: Query<EntityRow>,
) {
    if !st.dirty {
        return;
    }
    st.rebuild(&rows);
    st.dirty = false;
}
