//! 屏幕空间反射帧编排取用束：设置 + 自治运行时包（备料、push 打包与历史推进已下沉至 [`ReflectionGpu`]）。

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::render::{ReflectionGpu, ReflectionSettings};

/// 反射取用束：设置 + 自治 GPU 运行时包。
#[derive(SystemParam)]
pub(in crate::driver) struct ReflectionInput<'w> {
    pub(in crate::driver) settings: Res<'w, ReflectionSettings>,
    pub(in crate::driver) gpu: ResMut<'w, ReflectionGpu>,
}
