use bevy::prelude::*;

use super::transform_edit_type::TransformEdit;

/// egui pass 生成、[`apply_transform_edits`] 消费的编辑队列。
#[derive(Resource, Default)]
pub struct TransformEditQueue(pub Vec<(Entity, TransformEdit)>);
