//! 层级树索引供 egui 与 BRP 共用。
//! 只收录带 Name、层级、相机、灯、mesh、材质、WorldAssetRoot 或 Transform 的实体；total 统计全部查询实体。
//! 根按实体号排序；递归时跳过未收录子实体所在的整枝。
//!
//! 一类型一文件：`SceneTreeNode` / `SceneTreeIndex` 各占一个子文件，本 `mod.rs`
//! 统一重导出，旧导入路径 `editing::scene_tree::X` 保持不变。

mod scene_tree_index;
mod scene_tree_node;

use bevy::{
    camera::Camera,
    light::DirectionalLight,
    pbr::{MeshMaterial3d, StandardMaterial},
    prelude::*,
    world_serialization::WorldAssetRoot,
};

pub(crate) use self::scene_tree_index::SceneTreeIndex;
pub(crate) use self::scene_tree_node::SceneTreeNode;

/// 层级树索引使用的查询字段。
pub(crate) type EntityRow = (
    Entity,
    Option<&'static Name>,
    Option<&'static Children>,
    Has<ChildOf>,
    Has<Camera>,
    Has<DirectionalLight>,
    Option<&'static Mesh3d>,
    Option<&'static MeshMaterial3d<StandardMaterial>>,
    Has<WorldAssetRoot>,
    Option<&'static Transform>,
    Option<&'static GlobalTransform>,
);

/// 消费方递归时使用的深度上限，避免病态层级触发栈溢出。
pub(crate) const TREE_MAX_DEPTH: usize = 1024;

/// 优先使用 Name；否则按实体角色命名，并显示实体号和组件标签。
fn node_label(
    entity: Entity,
    name: Option<&Name>,
    cam: bool,
    light: bool,
    mesh: bool,
    mat: bool,
    root: bool,
) -> String {
    let role = if let Some(name) = name {
        name.as_str().to_owned()
    } else if cam {
        "相机".to_owned()
    } else if light {
        "方向光".to_owned()
    } else if root {
        "WorldAssetRoot".to_owned()
    } else {
        "实体".to_owned()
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
