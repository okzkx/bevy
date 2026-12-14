//! 透明层的帧侧单元：取用束（`TransparentInput`）、计数清零与录制束备料。

use bevy::{ecs::system::SystemParam, prelude::*};

use crate::{
    common::error_syntax::ResultTierExt,
    render::{Prepared, TransparentFrame, TransparentGpu},
};

/// 透明层取用束（自治 `TransparentGpu` 单资源）。
#[derive(SystemParam)]
pub(in crate::driver) struct TransparentInput<'w> {
    pub(in crate::driver) gpu: ResMut<'w, TransparentGpu>,
}

impl TransparentInput<'_> {
    /// 本帧槽透明行数清零，collect 在 GPU 上从 0 原子累加。
    pub(in crate::driver) fn clear_slot_count(&mut self, slot: usize) -> Result<(), BevyError> {
        self.gpu
            .clear_slot_count(slot)
            .or_fatal("透明行计数清零失败，渲染链无法继续")
    }
}

/// 备料本帧透明层录制束与自报追踪；在场行数超过透明行容量时报错退出。
pub(in crate::driver) fn transparent_draw(
    transparent: &TransparentInput,
    slot: usize,
    count: u32,
) -> Result<Prepared<TransparentFrame>, BevyError> {
    transparent
        .gpu
        .prepare(slot, count)
        .or_fatal("透明行收集 dispatch 输入组装失败，渲染链无法继续")
}
