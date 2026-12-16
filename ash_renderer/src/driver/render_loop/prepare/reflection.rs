//! 屏幕空间反射帧编排取用束：设置 + 自治运行时包（备料、push 打包与历史推进已下沉至 [`ReflectionGpu`]）。

use ash::vk;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::common::error_syntax::ResultTierExt;
use crate::driver::view::FrameView;
use crate::render::{
    Context, DescSet, GBufferGpu, ReflectionGpu, ReflectionPrepareInput, ReflectionPrepared,
    ReflectionSettings, RenderMode,
};

/// 反射取用束：设置 + 自治 GPU 运行时包。
#[derive(SystemParam)]
pub(in crate::driver) struct ReflectionInput<'w> {
    pub(in crate::driver) settings: Res<'w, ReflectionSettings>,
    pub(in crate::driver) gpu: ResMut<'w, ReflectionGpu>,
}

/// 反射备料的只读上下文（收拢参数避免 `too_many_arguments`）。
pub(in crate::driver) struct ReflectionFrameArgs<'a> {
    pub(in crate::driver) ctx: &'a Context,
    pub(in crate::driver) view: &'a FrameView,
    pub(in crate::driver) display_mode: RenderMode,
    pub(in crate::driver) slot: usize,
    pub(in crate::driver) extent: vk::Extent2D,
    pub(in crate::driver) gbuffer: &'a GBufferGpu,
    pub(in crate::driver) frame_set: DescSet,
    pub(in crate::driver) ibl_set: DescSet,
    pub(in crate::driver) scgi_set: DescSet,
    pub(in crate::driver) ssao_set: DescSet,
}

impl ReflectionInput<'_> {
    /// 反射自治备料：按 scale 确保目标匹配并打包 128B push（关档/调试视图返回 `None`）。
    pub(in crate::driver) fn prepare(
        &mut self,
        args: ReflectionFrameArgs<'_>,
    ) -> Result<ReflectionPrepared, BevyError> {
        let camera = args.view.camera.as_ref().map(|c| (c.pos, c.rot));
        self.gpu
            .prepare(
                args.ctx,
                ReflectionPrepareInput {
                    settings: &self.settings,
                    view_proj: args.view.view_proj,
                    camera,
                    mode: args.display_mode,
                    slot: args.slot,
                    extent: args.extent,
                    hdr_image: args.gbuffer.hdr_image(args.slot),
                    hdr_view: args.gbuffer.hdr_view(args.slot),
                    frame_set: args.frame_set,
                    gbuffer_set: args.gbuffer.sampled_set(args.slot),
                    ibl_set: args.ibl_set,
                    scgi_set: args.scgi_set,
                    ssao_set: args.ssao_set,
                },
            )
            .or_fatal("反射目标重建失败，渲染链无法继续")
    }
}
