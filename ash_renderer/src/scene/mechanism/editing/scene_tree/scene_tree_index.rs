use std::collections::HashMap;

use bevy::prelude::*;

use super::super::scene_tree::node_label;
use super::super::scene_tree::EntityRow;
use super::super::scene_tree::SceneTreeNode;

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
                || mesh.is_some()
                || mat.is_some()
                || root
                || local.is_some()
                || global.is_some();
            if relevant {
                nodes.insert(
                    entity,
                    SceneTreeNode::new(
                        node_label(
                            entity,
                            name,
                            cam,
                            light,
                            mesh.is_some(),
                            mat.is_some(),
                            root,
                        ),
                        children.map(|c| c.iter().collect()).unwrap_or_default(),
                        has_parent,
                    ),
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
