//! 层级树索引供 egui 与 BRP 共用。
//! 只收录带 Name、层级、相机、灯、mesh、材质、WorldAssetRoot 或 Transform 的实体；total 统计全部查询实体。
//! 根按实体号排序；递归时跳过未收录子实体所在的整枝。

use std::collections::HashMap;

use bevy::{
    camera::Camera,
    light::{DirectionalLight, PointLight, SpotLight},
    prelude::*,
    world_serialization::WorldAssetRoot,
};

use ash_common::material::AshMeshMaterial;

/// 场景层级树识别出的解析光源类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneLightKind {
    Directional,
    Point,
    Spot,
}

pub struct SceneTreeNode {
    pub label: String,
    /// 子实体清单（含不相关者，消费方按表过滤）。
    pub children: Vec<Entity>,
    /// 是否有父实体。
    has_parent: bool,
    /// 是否带有 Camera（用于层级树分类筛选）。
    pub has_camera: bool,
    /// 是否带有 Mesh3d（用于层级树分类筛选）。
    pub has_mesh: bool,
    /// 解析光源类型（方向光 / 点光 / 聚光）。
    pub light_kind: Option<SceneLightKind>,
}

impl SceneTreeNode {
    pub fn has_parent(&self) -> bool {
        self.has_parent
    }

    #[doc(hidden)]
    pub fn test_node(
        label: impl Into<String>,
        children: Vec<Entity>,
        has_parent: bool,
        has_mesh: bool,
        light_kind: Option<SceneLightKind>,
    ) -> Self {
        Self {
            label: label.into(),
            children,
            has_parent,
            has_camera: false,
            has_mesh,
            light_kind,
        }
    }
}

pub struct SceneTreeIndex {
    pub nodes: HashMap<Entity, SceneTreeNode>,
    /// 根（相关且无父），按实体号升序。
    pub roots: Vec<Entity>,
    /// 走访的实体总数（相关 + 被滤）。
    pub total: usize,
}

impl SceneTreeIndex {
    pub fn build(rows: &Query<EntityRow>) -> Self {
        let mut nodes: HashMap<Entity, SceneTreeNode> = HashMap::new();
        let mut total = 0usize;
        for (
            entity,
            name,
            children,
            has_parent,
            cam,
            dir_light,
            point_light,
            spot_light,
            mesh,
            mat,
            root,
            local,
            global,
        ) in rows
        {
            total += 1;
            let light_kind = if dir_light {
                Some(SceneLightKind::Directional)
            } else if point_light {
                Some(SceneLightKind::Point)
            } else if spot_light {
                Some(SceneLightKind::Spot)
            } else {
                None
            };
            let relevant = name.is_some()
                || children.is_some()
                || has_parent
                || cam
                || light_kind.is_some()
                || mesh
                || mat
                || root
                || local
                || global;
            if relevant {
                nodes.insert(
                    entity,
                    SceneTreeNode {
                        label: node_label(entity, name, cam, light_kind, mesh, mat, root),
                        children: children.map(|c| c.iter().collect()).unwrap_or_default(),
                        has_parent,
                        has_camera: cam,
                        has_mesh: mesh,
                        light_kind,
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
pub type EntityRow = (
    Entity,
    Option<&'static Name>,
    Option<&'static Children>,
    Has<ChildOf>,
    Has<Camera>,
    Has<DirectionalLight>,
    Has<PointLight>,
    Has<SpotLight>,
    Has<Mesh3d>,
    Has<AshMeshMaterial>,
    Has<WorldAssetRoot>,
    Has<Transform>,
    Has<GlobalTransform>,
);

/// 消费方递归时使用的深度上限，避免病态层级触发栈溢出。
pub const TREE_MAX_DEPTH: usize = 1024;

/// 优先使用 Name；否则按实体角色命名，并显示实体号和组件标签（零临时 String 分配）。
fn node_label(
    entity: Entity,
    name: Option<&Name>,
    cam: bool,
    light_kind: Option<SceneLightKind>,
    mesh: bool,
    mat: bool,
    root: bool,
) -> String {
    let role: &str = if let Some(name) = name {
        name.as_str()
    } else if cam {
        "相机"
    } else if let Some(kind) = light_kind {
        match kind {
            SceneLightKind::Directional => "方向光",
            SceneLightKind::Point => "点光源",
            SceneLightKind::Spot => "聚光灯",
        }
    } else if root {
        "WorldAssetRoot"
    } else {
        "实体"
    };
    let mut label = format!("{role} #{}", entity.index());
    if let Some(kind) = light_kind {
        label.push_str(match kind {
            SceneLightKind::Directional => "  [方向光]",
            SceneLightKind::Point => "  [点光]",
            SceneLightKind::Spot => "  [聚光]",
        });
    }
    if mesh {
        label.push_str("  [mesh]");
    }
    if mat {
        label.push_str("  [mat]");
    }
    label
}
