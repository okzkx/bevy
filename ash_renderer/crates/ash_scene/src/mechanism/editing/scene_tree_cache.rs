//! 增量场景层级树缓存（下沉至 `ash_scene`，零 `egui`、零 `ash::vk`）：
//! 通过生命周期观测器追踪实体增删与组件变动，仅在脏时重建 [`SceneTreeIndex`] 并推进
//! 单调递增 `generation`，为 BRP `scene_tree` 懒展开、服务端搜索、祖先链定位与
//! `editor_snapshot` 心跳提供低开销共享底座。

use std::collections::{HashMap, HashSet};

use bevy::{
    camera::Camera,
    ecs::lifecycle::{Insert, Remove},
    light::{DirectionalLight, PointLight, SpotLight},
    prelude::*,
    world_serialization::WorldAssetRoot,
};

use ash_common::material::{AshMaterial, AshMeshMaterial};
use ash_macros::system;

use super::scene_tree::{EntityRow, SceneTreeIndex, SceneTreeNode, TREE_MAX_DEPTH};

/// 触发层级树缓存标脏的组件集合（Bevy 0.20 生命周期观察器采用 OR 语义匹配）。
type TrackedTreeComponents = (
    Name,
    Children,
    ChildOf,
    Camera,
    DirectionalLight,
    PointLight,
    SpotLight,
    Mesh3d,
    AshMeshMaterial,
    WorldAssetRoot,
    Transform,
    GlobalTransform,
);

/// 层级树分类筛选器（BRP 与外置编辑器共用）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SceneTreeFilter {
    #[default]
    All,
    Mesh,
    Light,
    Emissive,
    Camera,
}

impl SceneTreeFilter {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "all" => Some(Self::All),
            "mesh" => Some(Self::Mesh),
            "light" => Some(Self::Light),
            "emissive" => Some(Self::Emissive),
            "camera" => Some(Self::Camera),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Mesh => "mesh",
            Self::Light => "light",
            Self::Emissive => "emissive",
            Self::Camera => "camera",
        }
    }
}

/// 增量层级树缓存资源：稳态 O(1) 命中，仅在组件/实体增删时标脏并在查询时按需重建。
#[derive(Resource)]
pub struct SceneTreeCache {
    index: SceneTreeIndex,
    parent_map: HashMap<Entity, Entity>,
    emissive_entities: HashSet<Entity>,
    generation: u64,
    dirty: bool,
}

impl Default for SceneTreeCache {
    fn default() -> Self {
        Self {
            index: SceneTreeIndex {
                nodes: HashMap::new(),
                roots: Vec::new(),
                total: 0,
            },
            parent_map: HashMap::new(),
            emissive_entities: HashSet::new(),
            // 初始代数为 1（与首查结果一致）；后续每次由干净转脏边沿递增，供只读快照立即感知。
            generation: 1,
            dirty: true,
        }
    }
}

impl SceneTreeCache {
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// 标记层级树已脏：在干净 → 脏边沿立即推进代数，使只读 `editor_snapshot` 无需重建树即可感知变化。
    pub fn mark_dirty(&mut self) {
        if !self.dirty {
            self.dirty = true;
            self.generation = self.generation.wrapping_add(1).max(1);
        }
    }

    #[must_use]
    pub fn index(&self) -> &SceneTreeIndex {
        &self.index
    }

    #[must_use]
    pub fn parent_of(&self, entity: Entity) -> Option<Entity> {
        self.parent_map.get(&entity).copied()
    }

    #[must_use]
    pub fn is_emissive(&self, entity: Entity) -> bool {
        self.emissive_entities.contains(&entity)
    }

    /// 返回按 `root → ... → direct_parent` 排序的祖先链（不含 `target` 本身）。
    #[must_use]
    pub fn ancestors_of(&self, target: Entity) -> Vec<Entity> {
        let mut rev = Vec::new();
        let mut seen = HashSet::new();
        let mut cur = target;
        for _ in 0..TREE_MAX_DEPTH {
            let Some(&parent) = self.parent_map.get(&cur) else {
                break;
            };
            if !seen.insert(parent) {
                break;
            }
            rev.push(parent);
            cur = parent;
        }
        rev.reverse();
        rev
    }

    /// 节点深度（根节点为 0）。
    #[must_use]
    pub fn depth_of(&self, entity: Entity) -> usize {
        self.ancestors_of(entity).len()
    }

    /// 返回指定父节点下全部相关直接子实体；`parent == None` 返回顶层根实体列表。
    #[must_use]
    pub fn children_of(&self, parent: Option<Entity>) -> Vec<Entity> {
        match parent {
            None => self.index.roots.clone(),
            Some(p) => self
                .index
                .nodes
                .get(&p)
                .map(|node| {
                    node.children
                        .iter()
                        .copied()
                        .filter(|c| self.index.nodes.contains_key(c))
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    /// 直接相关子实体个数（O(children)）。
    #[must_use]
    pub fn relevant_child_count(&self, entity: Entity) -> usize {
        self.index.nodes.get(&entity).map_or(0, |node| {
            node.children
                .iter()
                .filter(|c| self.index.nodes.contains_key(c))
                .count()
        })
    }

    /// 服务端关键词 + 分类筛选，返回按树前序（DFS）排列的直接匹配实体清单。
    #[must_use]
    pub fn search(&self, query: &str, filter: SceneTreeFilter) -> Vec<Entity> {
        let needle = query.trim().to_lowercase();
        let mut matched = Vec::new();
        let mut seen = HashSet::new();
        for &root in &self.index.roots {
            self.collect_matches_dfs(root, 0, &needle, filter, &mut seen, &mut matched);
        }
        matched
    }

    fn collect_matches_dfs(
        &self,
        entity: Entity,
        depth: usize,
        needle: &str,
        filter: SceneTreeFilter,
        seen: &mut HashSet<Entity>,
        out: &mut Vec<Entity>,
    ) {
        if depth > TREE_MAX_DEPTH || !seen.insert(entity) {
            return;
        }
        let Some(node) = self.index.nodes.get(&entity) else {
            return;
        };
        if self.node_matches(entity, node, needle, filter) {
            out.push(entity);
        }
        for &child in &node.children {
            if self.index.nodes.contains_key(&child) {
                self.collect_matches_dfs(child, depth + 1, needle, filter, seen, out);
            }
        }
    }

    fn node_matches(
        &self,
        entity: Entity,
        node: &SceneTreeNode,
        needle_lower: &str,
        filter: SceneTreeFilter,
    ) -> bool {
        let category_ok = match filter {
            SceneTreeFilter::All => true,
            SceneTreeFilter::Mesh => node.has_mesh,
            SceneTreeFilter::Light => node.light_kind.is_some(),
            SceneTreeFilter::Emissive => self.emissive_entities.contains(&entity),
            SceneTreeFilter::Camera => node.has_camera,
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

    /// 用新的 `SceneTreeIndex` 与自发光实体集合替换缓存并清除脏标。
    pub fn update_from_index(
        &mut self,
        index: SceneTreeIndex,
        emissive_entities: HashSet<Entity>,
    ) {
        let mut parent_map = HashMap::with_capacity(index.nodes.len());
        for (&parent, node) in &index.nodes {
            for &child in &node.children {
                if index.nodes.contains_key(&child) {
                    parent_map.insert(child, parent);
                }
            }
        }
        self.index = index;
        self.parent_map = parent_map;
        self.emissive_entities = emissive_entities;
        if self.dirty {
            self.dirty = false;
            if self.generation == 0 {
                self.generation = 1;
            }
        } else {
            self.generation = self.generation.wrapping_add(1).max(1);
        }
    }

    /// 若缓存已脏或尚未初始化，则在 `&mut World` 上按需重建；否则 O(1) 直接返回。
    pub fn ensure_fresh(world: &mut World) {
        let needs_rebuild = world
            .get_resource::<Self>()
            .is_none_or(|cache| cache.dirty || cache.generation == 0);
        if !needs_rebuild {
            return;
        }
        let mut query = world.query::<EntityRow>();
        let index = SceneTreeIndex::build(&query.query(world));
        let emissive = collect_emissive_entities(world);
        if let Some(mut cache) = world.get_resource_mut::<Self>() {
            cache.update_from_index(index, emissive);
        } else {
            let mut cache = Self::default();
            cache.update_from_index(index, emissive);
            world.insert_resource(cache);
        }
    }
}

/// 直接遍历带 `AshMeshMaterial` 的实体与材质资产容器收集自发光实体，不依赖上传账本滞后同步。
fn collect_emissive_entities(world: &mut World) -> HashSet<Entity> {
    let mut set = HashSet::new();
    let pairs: Vec<(Entity, AssetId<AshMaterial>)> = {
        let mut q = world.query::<(Entity, &AshMeshMaterial)>();
        q.iter(world).map(|(e, m)| (e, m.0.id())).collect()
    };
    let Some(materials) = world.get_resource::<Assets<AshMaterial>>() else {
        return set;
    };
    for (entity, mat_id) in pairs {
        let Some(mat) = materials.get(mat_id) else {
            continue;
        };
        let max_emissive = mat
            .emissive
            .red
            .max(mat.emissive.green)
            .max(mat.emissive.blue);
        if max_emissive > 1e-4 || mat.emissive_texture.is_some() {
            set.insert(entity);
        }
    }
    set
}

fn mark_cache_dirty_insert(
    _: On<Insert<TrackedTreeComponents>>,
    cache: Option<ResMut<SceneTreeCache>>,
) {
    if let Some(mut cache) = cache {
        cache.mark_dirty();
    }
}

fn mark_cache_dirty_remove(
    _: On<Remove<TrackedTreeComponents>>,
    cache: Option<ResMut<SceneTreeCache>>,
) {
    if let Some(mut cache) = cache {
        cache.mark_dirty();
    }
}

/// 捕获原位修改 `Name` 或 `AshMeshMaterial`（不触发组件 Insert）的变更并标脏层级树。
#[system]
fn mark_tree_dirty_on_in_place_changes(
    changed_names: Query<(), Changed<Name>>,
    changed_materials: Query<(), Changed<AshMeshMaterial>>,
    mut cache: ResMut<SceneTreeCache>,
) {
    if !changed_names.is_empty() || !changed_materials.is_empty() {
        cache.mark_dirty();
    }
}

/// 注册增量层级树缓存、组件限定生命周期脏观测器与原位变更检测系统。
pub fn add_scene_tree_cache(app: &mut App) -> &mut App {
    app.init_resource::<SceneTreeCache>()
        .add_observer(mark_cache_dirty_insert)
        .add_observer(mark_cache_dirty_remove)
        .add_systems(PostUpdate, mark_tree_dirty_on_in_place_changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mechanism::editing::SceneLightKind;

    #[test]
    fn cache_tracks_ancestors_lazy_children_and_search() {
        let mut world = World::new();
        let root = world.spawn(Name::new("WorldRoot")).id();
        let group = world.spawn((Name::new("ArchGroup"), ChildOf(root))).id();
        let leaf = world
            .spawn((Name::new("LampPost"), PointLight::default(), ChildOf(group)))
            .id();

        SceneTreeCache::ensure_fresh(&mut world);
        let cache = world.resource::<SceneTreeCache>();
        let gen1 = cache.generation();
        assert!(gen1 >= 1);
        assert_eq!(cache.ancestors_of(leaf), vec![root, group]);
        assert_eq!(cache.children_of(None), vec![root]);
        assert_eq!(cache.children_of(Some(root)), vec![group]);
        assert_eq!(cache.children_of(Some(group)), vec![leaf]);
        assert_eq!(cache.search("lamp", SceneTreeFilter::Light), vec![leaf]);
        assert!(cache.search("lamp", SceneTreeFilter::Mesh).is_empty());

        // 未标脏时重复 ensure_fresh 不推进代数
        SceneTreeCache::ensure_fresh(&mut world);
        assert_eq!(world.resource::<SceneTreeCache>().generation(), gen1);
        assert_eq!(
            world.resource::<SceneTreeCache>().index().nodes[&leaf].light_kind,
            Some(SceneLightKind::Point)
        );
    }

    #[test]
    fn component_observers_advance_generation_on_spawn_despawn_rename_and_emissive() {
        let mut app = App::new();
        app.init_resource::<Assets<AshMaterial>>();
        add_scene_tree_cache(&mut app);

        let initial = app.world_mut().spawn(Name::new("Initial")).id();
        app.update();
        SceneTreeCache::ensure_fresh(app.world_mut());
        let gen1 = app.world().resource::<SceneTreeCache>().generation();
        assert!(!app.world().resource::<SceneTreeCache>().is_dirty());

        // 1. 首查之后新增实体：组件限定 Insert 观测器立即标脏并推进只读可见代数
        let mat_handle = app
            .world_mut()
            .resource_mut::<Assets<AshMaterial>>()
            .add(AshMaterial {
                emissive: LinearRgba::rgb(2.0, 1.0, 0.5),
                ..Default::default()
            });
        let added = app
            .world_mut()
            .spawn((Name::new("NewLamp"), AshMeshMaterial(mat_handle)))
            .id();
        let gen_after_spawn = app.world().resource::<SceneTreeCache>().generation();
        assert!(gen_after_spawn > gen1, "新增实体必须立即推进 tree_gen");
        assert!(app.world().resource::<SceneTreeCache>().is_dirty());

        SceneTreeCache::ensure_fresh(app.world_mut());
        assert_eq!(
            app.world().resource::<SceneTreeCache>().generation(),
            gen_after_spawn
        );
        assert!(app.world().resource::<SceneTreeCache>().is_emissive(added));
        assert_eq!(
            app.world()
                .resource::<SceneTreeCache>()
                .search("newlamp", SceneTreeFilter::Emissive),
            vec![added]
        );

        // 2. 原位修改 Name：PostUpdate 变更检测标脏并推进代数
        app.world_mut()
            .get_mut::<Name>(initial)
            .unwrap()
            .set("RenamedRoot");
        app.update();
        let gen_after_rename = app.world().resource::<SceneTreeCache>().generation();
        assert!(gen_after_rename > gen_after_spawn, "原地改名必须推进 tree_gen");
        SceneTreeCache::ensure_fresh(app.world_mut());
        assert_eq!(
            app.world()
                .resource::<SceneTreeCache>()
                .search("renamedroot", SceneTreeFilter::All),
            vec![initial]
        );

        // 3. 销毁实体：组件限定 Remove 观测器立即标脏并推进代数
        app.world_mut().despawn(added);
        let gen_after_despawn = app.world().resource::<SceneTreeCache>().generation();
        assert!(
            gen_after_despawn > gen_after_rename,
            "销毁实体必须立即推进 tree_gen"
        );
        SceneTreeCache::ensure_fresh(app.world_mut());
        assert!(!app.world().resource::<SceneTreeCache>().index().nodes.contains_key(&added));
    }
}
