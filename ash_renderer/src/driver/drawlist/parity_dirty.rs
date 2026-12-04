use bevy::prelude::*;

use crate::scene::InstanceLedger;

/// 本帧槽的奇偶脏集（模型环/LOD 表环）：须在取组装视图之前从账本取走——此后
/// 视图对账本共享借用，环写入全程不再可变访问账本。
pub(crate) struct ParityDirty {
    pub(crate) model: Vec<Entity>,
    pub(crate) lod: Vec<Entity>,
}

impl ParityDirty {
    pub(crate) fn take(ledger: &mut InstanceLedger, frame: usize) -> Self {
        Self {
            model: ledger.take_model_dirty(frame),
            lod: ledger.take_lod_dirty(frame),
        }
    }
}
