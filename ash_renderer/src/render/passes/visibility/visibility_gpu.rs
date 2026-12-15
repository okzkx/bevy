//! 可见性链运行时自治包：收拢 `CullPass` / `OcclusionPass` / `LodPass` / `IndirectPass` /
//! `HizReducePass` / `HizPyramid`，统一两阶段初始化、窗口 resize 与提交后状态发布。

use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{SetLayout, SetLayouts};
use crate::render::core::device::context::Context;

use super::passes::{CullPass, HizReducePass, IndirectPass, LodPass, OcclusionPass};
use super::resources::HizPyramid;

/// 可见性链初始化阶段 A 产物：建 Hi-Z 金字塔并交出遮挡采样集布局。
pub struct VisibilityStage {
    hiz: HizPyramid,
}

impl VisibilityStage {
    /// 创建 Hi-Z 金字塔及归约/遮挡描述符集布局。
    ///
    /// # Errors
    /// 格式能力不足或金字塔创建失败。
    pub fn new(ctx: &Context, extent: vk::Extent2D, depth_images: &[vk::Image]) -> Result<Self> {
        Ok(Self {
            hiz: HizPyramid::new(ctx, extent, depth_images)?,
        })
    }

    #[must_use]
    pub fn occlusion_layout(&self) -> SetLayout {
        self.hiz.occlusion_layout()
    }

    /// 阶段 B：接入全局 `SetLayouts` 建五条 compute 管线，产出单资源 [`VisibilityGpu`]。
    ///
    /// # Errors
    /// 任一管线创建失败。
    pub fn finish(self, ctx: &Context, layouts: &SetLayouts) -> Result<VisibilityGpu> {
        let cull = CullPass::new(ctx, layouts)?;
        let occlusion = OcclusionPass::new(ctx, layouts)?;
        let lod = LodPass::new(ctx, layouts)?;
        let indirect = IndirectPass::new(ctx, layouts)?;
        let hiz_reduce = HizReducePass::new(ctx, self.hiz.reduce_layout())?;
        Ok(VisibilityGpu {
            cull,
            occlusion,
            lod,
            indirect,
            hiz_reduce,
            hiz: self.hiz,
        })
    }
}

/// 可见性链运行时单资源（Drop 顺序：五条 compute 管线先于 Hi-Z 金字塔与描述符集布局）。
#[derive(Resource)]
pub struct VisibilityGpu {
    cull: CullPass,
    occlusion: OcclusionPass,
    lod: LodPass,
    indirect: IndirectPass,
    hiz_reduce: HizReducePass,
    hiz: HizPyramid,
}

impl VisibilityGpu {
    /// 窗口 resize 时随深度附件同步重建 Hi-Z 金字塔（`initialized` 与 `warmup` 重置）。
    ///
    /// # Errors
    /// 排空或金字塔重建失败。
    pub fn resize(
        &mut self,
        ctx: &Context,
        extent: vk::Extent2D,
        depth_images: &[vk::Image],
    ) -> Result<()> {
        self.hiz.rebuild(ctx, extent, depth_images)
    }

    /// `queue_submit` 成功后发布本槽 Hi-Z 金字塔已初始化状态并推进 warmup。
    pub fn on_submitted(&mut self, slot: usize) {
        self.hiz.note_submitted(slot);
    }

    #[must_use]
    pub fn cull(&self) -> &CullPass {
        &self.cull
    }

    #[must_use]
    pub fn occlusion(&self) -> &OcclusionPass {
        &self.occlusion
    }

    #[must_use]
    pub fn lod(&self) -> &LodPass {
        &self.lod
    }

    #[must_use]
    pub fn indirect(&self) -> &IndirectPass {
        &self.indirect
    }

    #[must_use]
    pub fn hiz_reduce(&self) -> &HizReducePass {
        &self.hiz_reduce
    }

    #[must_use]
    pub fn hiz(&self) -> &HizPyramid {
        &self.hiz
    }
}
