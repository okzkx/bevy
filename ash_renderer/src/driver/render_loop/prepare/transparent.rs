//! 透明层的帧侧薄壳：取用束（`TransparentInput`）与零拷贝录制束备料。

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

/// 备料本帧透明层录制束与自报追踪；空场或无透明材质时跳过全部排序与前向录制，超容量报错退出。
pub(in crate::driver) fn transparent_draw<'a>(
    transparent: &'a TransparentInput<'_>,
    slot: usize,
    count: u32,
    has_transparent_material: bool,
) -> Result<Prepared<TransparentFrame<'a>>, BevyError> {
    transparent
        .gpu
        .prepare(slot, count, has_transparent_material)
        .or_fatal("透明行收集 dispatch 输入组装失败，渲染链无法继续")
}
