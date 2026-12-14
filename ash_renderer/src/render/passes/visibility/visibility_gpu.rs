//! 可见性链运行时自治包：收拢 `CullPass` / `OcclusionPass` / `LodPass` /
//! `IndirectPass` / `HizPyramid`，统一两阶段初始化、窗口 resize 与帧提交记账。

use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{SetLayout, SetLayouts};
use crate::render::core::device::context::Context;

use super::cull::CullPass;
use super::hiz::HizPyramid;
use super::indirect::IndirectPass;
use super::lod::LodPass;
use super::occlusion::OcclusionPass;

/// 可见性链初始化阶段 A 产物：建 Hi-Z 金字塔并交出遮挡采样集布局。
pub struct VisibilityStage {
    hiz: HizPyramid,
}

impl VisibilityStage {
    pub fn new(ctx: &Context, extent: vk::Extent2D, depth_images: &[vk::Image]) -> Result<Self> {
        Ok(Self {
            hiz: HizPyramid::new(ctx, extent, depth_images)?,
        })
    }

    #[must_use]
    pub fn occlusion_layout(&self) -> SetLayout {
        self.hiz.occlusion_layout()
    }

    pub fn finish(self, ctx: &Context, layouts: &SetLayouts) -> Result<VisibilityGpu> {
        let cull = CullPass::new(ctx, layouts)?;
        let occlusion = OcclusionPass::new(ctx, layouts)?;
        let lod = LodPass::new(ctx, layouts)?;
        let indirect = IndirectPass::new(ctx, layouts)?;
        Ok(VisibilityGpu {
            cull,
            occlusion,
            lod,
            indirect,
            hiz: self.hiz,
        })
    }
}

/// 可见性链运行时单资源（Drop 顺序：四条 compute 管线先于 Hi-Z 金字塔）。
#[derive(Resource)]
pub struct VisibilityGpu {
    cull: CullPass,
    occlusion: OcclusionPass,
    lod: LodPass,
    indirect: IndirectPass,
    hiz: HizPyramid,
}

impl VisibilityGpu {
    /// 窗口 resize 时随深度附件同步重建 Hi-Z 金字塔（warmup 重置）。
    pub fn resize(
        &mut self,
        ctx: &Context,
        extent: vk::Extent2D,
        depth_images: &[vk::Image],
    ) -> Result<()> {
        self.hiz.rebuild(ctx, extent, depth_images)
    }

    /// 帧提交完成后记账本帧 Hi-Z 归约完成（推进 warmup）。
    pub fn on_submitted(&mut self) {
        self.hiz.note_reduced();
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
    pub fn hiz(&self) -> &HizPyramid {
        &self.hiz
    }
}
