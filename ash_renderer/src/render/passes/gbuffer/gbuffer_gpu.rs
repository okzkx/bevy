//! G-buffer 运行时自治包：收拢 `GBufferPipeline` + `GBufferTargets`，统一两阶段初始化与
//! 随深度视图重建。

use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{DescSet, SetLayout, SetLayouts};
use crate::render::core::device::context::Context;
use crate::render::core::record::graphics::PipelineRef;

use super::gbuffer_pipeline::GBufferPipeline;
use super::gbuffer_targets::GBufferTargets;

/// G-buffer 初始化阶段 A 产物：建 G-buffer 附件并交出采样集布局。
pub struct GBufferStage {
    targets: GBufferTargets,
}

impl GBufferStage {
    pub fn new(ctx: &Context, extent: vk::Extent2D, depth_views: &[vk::ImageView]) -> Result<Self> {
        Ok(Self {
            targets: GBufferTargets::new(ctx, extent, depth_views)?,
        })
    }

    #[must_use]
    pub fn sampled_layout(&self) -> SetLayout {
        self.targets.sampled_layout()
    }

    pub fn finish(self, ctx: &Context, set_layouts: &SetLayouts) -> Result<GBufferGpu> {
        let pipeline = GBufferPipeline::new(ctx, set_layouts)?;
        Ok(GBufferGpu {
            pipeline,
            targets: self.targets,
        })
    }
}

/// G-buffer 自治 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆管线，再拆附件目标与布局。
#[derive(Resource)]
pub struct GBufferGpu {
    pipeline: GBufferPipeline,
    targets: GBufferTargets,
}

impl GBufferGpu {
    /// 窗口 resize 时按新尺寸与新深度视图重建 G-buffer 目标（幂等）。
    pub fn resize(
        &mut self,
        ctx: &Context,
        extent: vk::Extent2D,
        depth_views: &[vk::ImageView],
    ) -> Result<()> {
        self.targets.rebuild(ctx, extent, depth_views)
    }

    #[must_use]
    pub fn pipeline_rec(&self) -> PipelineRef {
        self.pipeline.rec()
    }

    #[must_use]
    pub fn sampled_set(&self, slot: usize) -> DescSet {
        self.targets.sampled_set(slot)
    }

    #[must_use]
    pub fn hdr_image(&self, slot: usize) -> vk::Image {
        self.targets.hdr_image(slot)
    }

    #[must_use]
    pub fn hdr_view(&self, slot: usize) -> vk::ImageView {
        self.targets.hdr_view(slot)
    }

    #[must_use]
    pub fn targets(&self) -> &GBufferTargets {
        &self.targets
    }
}
