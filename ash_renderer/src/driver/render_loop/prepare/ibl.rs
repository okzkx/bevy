//! 环境光照（IBL）帧编排取用束：设置 + 自治运行时包（烘焙判定与录制已下沉至 [`IblGpu`]）。

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::driver::view::{FrameLight, FrameView};
use crate::render::{IblBakeInput, IblBakePlan, IblGpu, IblSettings, SkySettings};

/// IBL 取用束：设置 + 自治 GPU 运行时包。
#[derive(SystemParam)]
pub(in crate::driver) struct IblInput<'w> {
    pub(in crate::driver) settings: Res<'w, IblSettings>,
    pub(in crate::driver) gpu: ResMut<'w, IblGpu>,
}

impl IblInput<'_> {
    /// 生成本帧环境光照烘焙计划（脏帧才重烘；天空关掉时回退常量 ambient）。
    pub(in crate::driver) fn prepare_plan(
        &mut self,
        sky: &SkySettings,
        light: &FrameLight,
        view: &FrameView,
    ) -> IblBakePlan {
        self.gpu.prepare(&IblBakeInput {
            sky,
            dir_to_light: light.dir_to_light,
            light_color: light.light_color,
            altitude: view.camera.map_or(0.0, |c| c.pos.y),
            enabled: self.settings.enabled && sky.enabled,
        })
    }
}
