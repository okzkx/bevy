//! 表面缓存 GI 帧编排取用束：设置 + 自治运行时包（备料与门控调度已下沉至 [`GiGpu::prepare`]）。

use ash::vk;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::common::error_syntax::ResultTierExt;
use crate::driver::view::{FrameLight, FrameView};
use crate::render::{
    Context, DescSet, GiEmissiveIncrement, GiFrameState, GiGpu, GiPrepareContext, GiPreparedFrame,
    GiSettings, LightClusterTable,
};

/// GI 取用束：设置 + 自治 GPU 运行时包。
#[derive(SystemParam)]
pub(in crate::driver) struct GiInput<'w> {
    pub(in crate::driver) settings: ResMut<'w, GiSettings>,
    pub(in crate::driver) gpu: ResMut<'w, GiGpu>,
}

/// GI 帧备料上下文（收拢驱动侧零散引用）。
pub(in crate::driver) struct GiFrameArgs<'a> {
    pub(in crate::driver) ctx: &'a Context,
    pub(in crate::driver) slot: usize,
    pub(in crate::driver) extent: vk::Extent2D,
    pub(in crate::driver) view: &'a FrameView,
    pub(in crate::driver) light: &'a FrameLight,
    pub(in crate::driver) scene_extents: Vec3,
    pub(in crate::driver) scene_clean: bool,
    pub(in crate::driver) env_bake: bool,
    pub(in crate::driver) frame_set: DescSet,
    pub(in crate::driver) gbuffer_set: DescSet,
    pub(in crate::driver) ibl_set: DescSet,
    pub(in crate::driver) ldr: (vk::ImageView, vk::Image, vk::Extent2D),
    pub(in crate::driver) instance_set: DescSet,
    pub(in crate::driver) texture_set: DescSet,
    pub(in crate::driver) ray_set: Option<DescSet>,
    pub(in crate::driver) instance_count: u32,
    pub(in crate::driver) lights: &'a LightClusterTable,
    pub(in crate::driver) emissive_increment: GiEmissiveIncrement<'a>,
}

impl GiInput<'_> {
    /// 户外自适应 Volume 扩展 + 统一 GI 帧备料。
    pub(in crate::driver) fn prepare(
        &mut self,
        state: &mut GiFrameState,
        args: GiFrameArgs<'_>,
    ) -> Result<GiPreparedFrame, BevyError> {
        if self
            .gpu
            .maybe_adapt_volume(
                args.ctx,
                &mut self.settings,
                args.scene_extents,
                args.instance_count,
                args.scene_clean,
            )
            .or_fatal("GI 自适应 Volume 表重建失败")?
        {
            state.on_table_rebuilt();
        }
        self.gpu
            .prepare(GiPrepareContext {
                ctx: args.ctx,
                slot: args.slot,
                extent: args.extent,
                settings: &self.settings,
                state,
                camera_pos: args.view.camera.map(|c| c.pos),
                view_proj: args.view.view_proj,
                scene_clean: args.scene_clean,
                env_bake: args.env_bake,
                dir_to_light: args.light.dir_to_light,
                light_color: args.light.light_color,
                ambient_color: args.light.ambient_color,
                frame_set: args.frame_set,
                gbuffer_set: args.gbuffer_set,
                ibl_set: args.ibl_set,
                ldr: args.ldr,
                instance_set: args.instance_set,
                texture_set: args.texture_set,
                ray_set: args.ray_set,
                instance_count: args.instance_count,
                lights: args.lights,
                emissive_increment: args.emissive_increment,
            })
            .or_fatal("GI 帧准备失败，渲染链无法继续")
    }
}
