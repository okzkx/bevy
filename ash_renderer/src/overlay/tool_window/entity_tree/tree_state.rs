//! 实体树选中态、拍平缓存、搜索筛选、3D 点选自动展开定位与脏信号观测维护。

use std::collections::{HashMap, HashSet};

use bevy::{
    ecs::lifecycle::{DespawnEvent, InsertEvent, RemoveEvent},
    prelude::*,
};

use ash_macros::system;

use crate::common::material::AshMaterial;

use crate::scene::{
    EntityRow, InstanceLedger, SceneTreeIndex, SceneTreeNode, SelectedEntity, TREE_MAX_DEPTH,
};

/// 实体层级树分类筛选器。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum EntityTreeFilter {
    #[default]
    All,
    Mesh,
    Light,
    Emissive,
}

impl EntityTreeFilter {
    pub(super) const ALL: [Self; 4] = [Self::All, Self::Mesh, Self::Light, Self::Emissive];

    #[must_use]
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Mesh => "网格",
            Self::Light => "光源",
            Self::Emissive => "自发光",
        }
    }
}

/// 拍平树一行：等高行数组元素。`depth` 只用于缩进，`expanded` 在重建时
/// 从展开态账读出（行渲染不自持折叠状态）。
pub(super) struct TreeRow {
    pub(super) entity: Entity,
    pub(super) depth: usize,
    pub(super) label: String,
    pub(super) has_children: bool,
    pub(super) expanded: bool,
    pub(super) direct_match: bool,
}

/// 树拍平缓存：展开状态自持 + 搜索/分类筛选 + 3D 点选自动展开滚动定位 + 脏信号才重建。
/// 稳态每帧零重建，egui pass 只读 [`EntityTreeState::rows`] 切片（`ScrollArea::show_rows`
/// 只构建视口内的行）——pass 成本与实体总数解耦。
#[derive(Resource)]
pub(in crate::overlay) struct EntityTreeState {
    pub(super) rows: Vec<TreeRow>,
    pub(super) relevant: usize,
    pub(super) total: usize,
    pub(super) matched: usize,
    pub(super) search_query: String,
    pub(super) filter: EntityTreeFilter,
    /// 本次重建后待滚动定位的拍平行号（UI 消费后清 `None`）。
    pub(super) scroll_to_row_index: Option<usize>,
    dirty: bool,
    /// 展开态账（按实体）：首次见到按默认（深度 < 2 展开）落账，之后跨重建保持。
    expanded: HashMap<Entity, bool>,
    /// 子实体 → 父实体反查表（仅在树重建时刷新，供祖先展开与筛选祖先保留使用）。
    parent_map: HashMap<Entity, Entity>,
    /// 已同步过自动展开定位的 `SelectedEntity::viewport_pick_seq()`。
    last_viewport_pick_seq: u64,
    /// 下次重建时需自动展开全部祖先并计算目标行号的实体。
    pending_scroll_to: Option<Entity>,
}

impl Default for EntityTreeState {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            relevant: 0,
            total: 0,
            matched: 0,
            search_query: String::new(),
            filter: EntityTreeFilter::All,
            scroll_to_row_index: None,
            dirty: true,
            expanded: HashMap::new(),
            parent_map: HashMap::new(),
            last_viewport_pick_seq: 0,
            pending_scroll_to: None,
        }
    }
}

impl EntityTreeState {
    pub(super) fn toggle_expanded(&mut self, entity: Entity) {
        let open = self.expanded.entry(entity).or_insert(true);
        *open = !*open;
        self.dirty = true;
    }

    pub(super) fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub(super) fn set_filter(&mut self, filter: EntityTreeFilter) {
        if self.filter != filter {
            self.filter = filter;
            self.dirty = true;
        }
    }

    #[must_use]
    pub(super) fn is_filtered(&self) -> bool {
        self.filter != EntityTreeFilter::All || !self.search_query.trim().is_empty()
    }

    /// 请求在下次树维护时自动展开 `entity` 的全部祖先路径并滚动到对应行（角落浮动条与 3D 点选共用）。
    pub(in crate::overlay) fn request_locate(&mut self, entity: Entity) {
        self.pending_scroll_to = Some(entity);
        self.dirty = true;
    }

    /// 重建拍平行数组：与 BRP `scene_tree` 共用 [`SceneTreeIndex`]，按筛选与展开态产等高行。
    fn rebuild(
        &mut self,
        rows: &Query<EntityRow>,
        ledger: Option<&InstanceLedger>,
        materials: Option<&Assets<AshMaterial>>,
    ) {
        let index = SceneTreeIndex::build(rows);
        let emissive_entities = collect_emissive_entities(ledger, materials);
        self.rebuild_from_index(&index, &emissive_entities);
    }

    fn rebuild_from_index(
        &mut self,
        index: &SceneTreeIndex,
        emissive_entities: &HashSet<Entity>,
    ) {
        self.parent_map = build_parent_map(&index.nodes);

        // 若正在为 3D 点选或「查看属性」定位目标实体，确保当前筛选/搜索不会把它藏掉，并展开整条祖先链。
        if let Some(target) = self.pending_scroll_to
            && let Some(node) = index.nodes.get(&target)
        {
            let needle_lower = self.search_query.trim().to_lowercase();
            let matches_now = node_matches(
                target,
                node,
                self.filter,
                &needle_lower,
                emissive_entities.contains(&target),
            );
            if !matches_now {
                self.filter = EntityTreeFilter::All;
                self.search_query.clear();
            }
            for ancestor in collect_ancestors(target, &self.parent_map) {
                self.expanded.insert(ancestor, true);
            }
        }

        let needle_lower = self.search_query.trim().to_lowercase();
        let filter_active = self.filter != EntityTreeFilter::All || !needle_lower.is_empty();
        let (direct_matches, visible_nodes) = if filter_active {
            compute_filtered_visibility(
                &index.nodes,
                &self.parent_map,
                self.filter,
                &needle_lower,
                emissive_entities,
            )
        } else {
            (HashSet::new(), HashSet::new())
        };

        self.rows.clear();
        let mut seen: HashSet<Entity> = HashSet::new();
        for root in &index.roots {
            self.flatten_row(
                *root,
                0,
                &index.nodes,
                filter_active,
                &direct_matches,
                &visible_nodes,
                &mut seen,
            );
        }
        // 只淘汰已彻底不存在的实体，保留收起子树与筛选隐藏项的展开记忆。
        self.expanded.retain(|e, _| index.nodes.contains_key(e));
        self.relevant = index.nodes.len();
        self.total = index.total;
        self.matched = if filter_active {
            direct_matches.len()
        } else {
            index.nodes.len()
        };

        if let Some(target) = self.pending_scroll_to.take() {
            self.scroll_to_row_index = self.rows.iter().position(|r| r.entity == target);
        }
    }

    #[expect(clippy::too_many_arguments, reason = "拍平递归需要传递只读索引与筛选可见集合")]
    fn flatten_row(
        &mut self,
        entity: Entity,
        depth: usize,
        nodes: &HashMap<Entity, SceneTreeNode>,
        filter_active: bool,
        direct_matches: &HashSet<Entity>,
        visible_nodes: &HashSet<Entity>,
        seen: &mut HashSet<Entity>,
    ) {
        if depth > TREE_MAX_DEPTH || !seen.insert(entity) {
            return;
        }
        if filter_active && !visible_nodes.contains(&entity) {
            return;
        }
        let Some(SceneTreeNode {
            label, children, ..
        }) = nodes.get(&entity)
        else {
            return;
        };
        let has_visible_children = if filter_active {
            children
                .iter()
                .any(|c| nodes.contains_key(c) && visible_nodes.contains(c))
        } else {
            children.iter().any(|c| nodes.contains_key(c))
        };
        let expanded = if has_visible_children {
            if filter_active {
                true
            } else {
                *self.expanded.entry(entity).or_insert(depth < 2)
            }
        } else {
            false
        };
        let direct_match = !filter_active || direct_matches.contains(&entity);
        self.rows.push(TreeRow {
            entity,
            depth,
            label: label.clone(),
            has_children: has_visible_children,
            expanded,
            direct_match,
        });
        if expanded {
            for &child in children {
                self.flatten_row(
                    child,
                    depth + 1,
                    nodes,
                    filter_active,
                    direct_matches,
                    visible_nodes,
                    seen,
                );
            }
        }
    }
}

fn collect_emissive_entities(
    ledger: Option<&InstanceLedger>,
    materials: Option<&Assets<AshMaterial>>,
) -> HashSet<Entity> {
    let mut set = HashSet::new();
    let (Some(ledger), Some(materials)) = (ledger, materials) else {
        return set;
    };
    for (entity, row) in ledger.rows() {
        let Some(mat) = materials.get(row.material.id()) else {
            continue;
        };
        let max_emissive = mat.emissive.red.max(mat.emissive.green).max(mat.emissive.blue);
        if max_emissive > 1e-4 || mat.emissive_texture.is_some() {
            set.insert(entity);
        }
    }
    set
}

fn build_parent_map(nodes: &HashMap<Entity, SceneTreeNode>) -> HashMap<Entity, Entity> {
    let mut parents = HashMap::with_capacity(nodes.len());
    for (&parent, node) in nodes {
        for &child in &node.children {
            if nodes.contains_key(&child) {
                parents.insert(child, parent);
            }
        }
    }
    parents
}

fn collect_ancestors(target: Entity, parent_map: &HashMap<Entity, Entity>) -> Vec<Entity> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut cur = target;
    for _ in 0..TREE_MAX_DEPTH {
        let Some(&parent) = parent_map.get(&cur) else {
            break;
        };
        if !seen.insert(parent) {
            break;
        }
        out.push(parent);
        cur = parent;
    }
    out
}

fn node_matches(
    entity: Entity,
    node: &SceneTreeNode,
    filter: EntityTreeFilter,
    needle_lower: &str,
    is_emissive: bool,
) -> bool {
    let category_ok = match filter {
        EntityTreeFilter::All => true,
        EntityTreeFilter::Mesh => node.has_mesh,
        EntityTreeFilter::Light => node.light_kind.is_some(),
        EntityTreeFilter::Emissive => is_emissive,
    };
    if !category_ok {
        return false;
    }
    if needle_lower.is_empty() {
        return true;
    }
    node.label.to_lowercase().contains(needle_lower)
        || entity.to_string().to_lowercase().contains(needle_lower)
}

fn compute_filtered_visibility(
    nodes: &HashMap<Entity, SceneTreeNode>,
    parent_map: &HashMap<Entity, Entity>,
    filter: EntityTreeFilter,
    needle_lower: &str,
    emissive_entities: &HashSet<Entity>,
) -> (HashSet<Entity>, HashSet<Entity>) {
    let mut direct = HashSet::new();
    let mut visible = HashSet::new();
    for (&entity, node) in nodes {
        if node_matches(
            entity,
            node,
            filter,
            needle_lower,
            emissive_entities.contains(&entity),
        ) {
            direct.insert(entity);
            visible.insert(entity);
            for ancestor in collect_ancestors(entity, parent_map) {
                visible.insert(ancestor);
            }
        }
    }
    (direct, visible)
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

/// 树拍平维护系统（Update，仅在实体树页激活且脏或出现新 3D 点选时重建）。
#[system]
pub(in crate::overlay) fn maintain_entity_tree(
    mut st: ResMut<EntityTreeState>,
    selected: Res<SelectedEntity>,
    ledger: Option<Res<InstanceLedger>>,
    materials: Option<Res<Assets<AshMaterial>>>,
    rows: Query<EntityRow>,
) {
    let pick_seq = selected.viewport_pick_seq();
    if pick_seq != st.last_viewport_pick_seq {
        st.last_viewport_pick_seq = pick_seq;
        if let Some(entity) = selected.entity() {
            st.request_locate(entity);
        }
    }
    if !st.dirty {
        return;
    }
    st.rebuild(&rows, ledger.as_deref(), materials.as_deref());
    st.dirty = false;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::SceneLightKind;

    fn sample_index() -> (SceneTreeIndex, Entity, Entity, Entity, Entity) {
        let mut world = World::new();
        let root = world.spawn_empty().id();
        let group = world.spawn_empty().id();
        let leaf_mesh = world.spawn_empty().id();
        let leaf_light = world.spawn_empty().id();

        let mut nodes = HashMap::new();
        nodes.insert(
            root,
            SceneTreeNode::test_node("SponzaRoot #0", vec![group], false, false, None),
        );
        nodes.insert(
            group,
            SceneTreeNode::test_node("ArchGroup #1", vec![leaf_mesh, leaf_light], true, false, None),
        );
        nodes.insert(
            leaf_mesh,
            SceneTreeNode::test_node("Curtain #2  [mesh]  [mat]", vec![], true, true, None),
        );
        nodes.insert(
            leaf_light,
            SceneTreeNode::test_node("Lantern #3  [点光]", vec![], true, false, Some(SceneLightKind::Point)),
        );
        (
            SceneTreeIndex {
                nodes,
                roots: vec![root],
                total: 4,
            },
            root,
            group,
            leaf_mesh,
            leaf_light,
        )
    }

    #[test]
    fn filter_and_search_keep_matching_leaves_and_ancestors() {
        let (index, root, group, leaf_mesh, leaf_light) = sample_index();
        let mut st = EntityTreeState::default();
        st.set_filter(EntityTreeFilter::Light);
        st.rebuild_from_index(&index, &HashSet::new());

        let entities: Vec<Entity> = st.rows.iter().map(|r| r.entity).collect();
        assert_eq!(entities, vec![root, group, leaf_light]);
        assert_eq!(st.matched, 1);

        st.set_filter(EntityTreeFilter::All);
        st.search_query = "curtain".to_owned();
        st.rebuild_from_index(&index, &HashSet::new());
        let entities: Vec<Entity> = st.rows.iter().map(|r| r.entity).collect();
        assert_eq!(entities, vec![root, group, leaf_mesh]);
        assert_eq!(st.matched, 1);
    }

    #[test]
    fn request_locate_expands_collapsed_ancestors_and_clears_conflicting_filter() {
        let (index, root, group, leaf_mesh, _) = sample_index();
        let mut st = EntityTreeState::default();
        st.expanded.insert(root, false);
        st.expanded.insert(group, false);
        st.set_filter(EntityTreeFilter::Light);
        st.request_locate(leaf_mesh);
        st.rebuild_from_index(&index, &HashSet::new());

        assert_eq!(st.filter, EntityTreeFilter::All);
        assert_eq!(st.expanded.get(&root), Some(&true));
        assert_eq!(st.expanded.get(&group), Some(&true));
        let idx = st.scroll_to_row_index.expect("应定位到目标行");
        assert_eq!(st.rows[idx].entity, leaf_mesh);
    }
}
