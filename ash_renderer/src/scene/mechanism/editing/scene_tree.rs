//! 层级树索引供 egui 与 BRP 共用。
//! 只收录带 Name、层级、相机、灯、mesh、材质、WorldAssetRoot 或 Transform 的实体；total 统计全部查询实体。
//! 根按实体号排序；递归时跳过未收录子实体所在的整枝。

use std::collections::HashMap;

use bevy::{
    camera::Camera,
    light::DirectionalLight,
    pbr::{MeshMaterial3d, StandardMaterial},
    prelude::*,
    world_serialization::WorldAssetRoot,
};

pub(crate) struct SceneTreeNode {
    pub(crate) label: String,
    /// 子实体清单（含不相关者，消费方按表过滤）。
    pub(crate) children: Vec<Entity>,
    /// 是否有父实体。
    has_parent: bool,
}

impl SceneTreeNode {
    pub(crate) fn has_parent(&self) -> bool {
        self.has_parent
    }
}

pub(crate) struct SceneTreeIndex {
    pub(crate) nodes: HashMap<Entity, SceneTreeNode>,
    /// 根（相关且无父），按实体号升序。
    pub(crate) roots: Vec<Entity>,
    /// 走访的实体总数（相关 + 被滤）。
    pub(crate) total: usize,
}

impl SceneTreeIndex {
    pub(crate) fn build(rows: &Query<EntityRow>) -> Self {
        let mut nodes: HashMap<Entity, SceneTreeNode> = HashMap::new();
        let mut total = 0usize;
        for (entity, name, children, has_parent, cam, light, mesh, mat, root, local, global) in rows
        {
            total += 1;
            let relevant = name.is_some()
                || children.is_some()
                || has_parent
                || cam
                || light
                || mesh
                || mat
                || root
                || local
                || global;
            if relevant {
                nodes.insert(
                    entity,
                    SceneTreeNode {
                        label: node_label(entity, name, cam, light, mesh, mat, root),
                        children: children.map(|c| c.iter().collect()).unwrap_or_default(),
                        has_parent,
                    },
                );
            }
        }
        let mut roots: Vec<Entity> = nodes
            .iter()
            .filter(|(_, node)| !node.has_parent())
            .map(|(entity, _)| *entity)
            .collect();
        roots.sort_by_key(|e| e.index());
        Self {
            nodes,
            roots,
            total,
        }
    }
}

/// 层级树索引使用的查询字段（存在性判断统一用 `Has<T>`，避免借用组件数据）。
pub(crate) type EntityRow = (
    Entity,
    Option<&'static Name>,
    Option<&'static Children>,
    Has<ChildOf>,
    Has<Camera>,
    Has<DirectionalLight>,
    Has<Mesh3d>,
    Has<MeshMaterial3d<StandardMaterial>>,
    Has<WorldAssetRoot>,
    Has<Transform>,
    Has<GlobalTransform>,
);

/// 消费方递归时使用的深度上限，避免病态层级触发栈溢出。
pub(crate) const TREE_MAX_DEPTH: usize = 1024;

/// 优先使用 Name；否则按实体角色命名，并显示实体号和组件标签（零临时 String 分配）。
fn node_label(
    entity: Entity,
    name: Option<&Name>,
    cam: bool,
    light: bool,
    mesh: bool,
    mat: bool,
    root: bool,
) -> String {
    let role: &str = if let Some(name) = name {
        name.as_str()
    } else if cam {
        "相机"
    } else if light {
        "方向光"
    } else if root {
        "WorldAssetRoot"
    } else {
        "实体"
    };
    let mut label = format!("{role} #{}", entity.index());
    if mesh {
        label.push_str("  [mesh]");
    }
    if mat {
        label.push_str("  [mat]");
    }
    label
}
