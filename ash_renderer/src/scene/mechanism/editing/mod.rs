mod asset_ops;
mod object_ops;
mod scene_op_error;
mod scene_tree;
mod transform_edit;

pub use asset_ops::{mutate_asset, MutateAsset};
pub use object_ops::{
    load_image_slot, load_mesh_rebind, load_world_scene_with_mode, reload_asset_path,
    replace_handles, resolve_primitive_source, spawn_primitive_clone, spawn_with_loaded_mesh,
};
pub(crate) use object_ops::{primitive_parts, HandleSwapReadback};
pub(crate) use scene_op_error::ObjectOpError;
pub use scene_op_error::{AssetOpError, TransformEditError};
#[cfg(test)]
pub(crate) use scene_tree::SceneLightKind;
pub(crate) use scene_tree::{EntityRow, SceneTreeIndex, SceneTreeNode, TREE_MAX_DEPTH};
pub use transform_edit::{apply_transform_edit, TransformEdit, TransformEditQueue};
pub(crate) use transform_edit::{apply_transform_edits, euler_deg_yxz};
