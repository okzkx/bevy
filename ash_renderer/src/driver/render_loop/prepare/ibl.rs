//! 环境光照（IBL）帧编排取用束：设置 + 自治运行时包（烘焙判定与录制已下沉至 [`IblGpu`]）。

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::render::{IblGpu, IblSettings};

/// IBL 取用束：设置 + 自治 GPU 运行时包。
#[derive(SystemParam)]
pub(in crate::driver) struct IblInput<'w> {
    pub(in crate::driver) settings: Res<'w, IblSettings>,
    pub(in crate::driver) gpu: ResMut<'w, IblGpu>,
}
