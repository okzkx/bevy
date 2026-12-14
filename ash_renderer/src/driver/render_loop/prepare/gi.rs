//! 表面缓存 GI 帧编排取用束：设置 + 自治运行时包（备料与门控调度已下沉至 [`GiGpu::prepare`]）。

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::render::{GiGpu, GiSettings};

/// GI 取用束：设置 + 自治 GPU 运行时包。
#[derive(SystemParam)]
pub(in crate::driver) struct GiInput<'w> {
    pub(in crate::driver) settings: ResMut<'w, GiSettings>,
    pub(in crate::driver) gpu: ResMut<'w, GiGpu>,
}
