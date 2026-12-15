//! SSAO 帧编排取用束：设置 + 自治运行时包（备料与 push 打包已下沉至 [`SsaoGpu::prepare`]）。

use ash::vk;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::common::error_syntax::ResultTierExt;
use crate::render::{
    Context, DescSet, Prepared, SsaoFrameDraw, SsaoGpu, SsaoPrepareInput, SsaoSettings,
};

/// SSAO 取用束：设置 + 自治 GPU 运行时包。
#[derive(SystemParam)]
pub(in crate::driver) struct SsaoInput<'w> {
    pub(in crate::driver) settings: Res<'w, SsaoSettings>,
    pub(in crate::driver) gpu: ResMut<'w, SsaoGpu>,
}

impl SsaoInput<'_> {
    /// SSAO 自治备料：确保目标尺寸、推进 IGN 帧号，产出录制束 + 合成第 7 集。
    pub(in crate::driver) fn prepare(
        &mut self,
        ctx: &Context,
        extent: vk::Extent2D,
        slot: usize,
        frame_set: DescSet,
        gbuffer_set: DescSet,
    ) -> Result<(Prepared<SsaoFrameDraw>, DescSet), BevyError> {
        self.gpu
            .prepare(
                ctx,
                SsaoPrepareInput {
                    extent,
                    settings: &self.settings,
                    slot,
                    frame_set,
                    gbuffer_set,
                },
            )
            .or_fatal("SSAO 目标重建失败，渲染链无法继续")
    }
}
