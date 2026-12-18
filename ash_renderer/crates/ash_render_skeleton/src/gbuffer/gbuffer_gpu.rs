//! G-buffer 运行时自治包：收拢 `GBufferPipeline` + `GBufferTargets`，统一两阶段初始化、
//! 静态采样器/池复用 resize 与四色 MRT 句柄出口。

use ash::vk;
use bevy::prelude::Resource;

use ash_render_core::error::Result;
use ash_render_core::core::binding::set_layout::{DescSet, SetLayout, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::core::pipeline::render_pack_lifecycle::{
    RenderPackLifecycle, RenderPackTier, ResizeContext,
};
use ash_render_core::core::record::graphics::PipelineRef;

use super::passes::gbuffer_pipeline::GBUFFER_WRITE_PIPELINE;
use super::passes::GBufferPipeline;
use super::resources::GBufferTargets;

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

    pub fn finish(
        self,
        ctx: &Context,
        set_layouts: &SetLayouts,
        shaders: &ShaderLibrary,
    ) -> Result<GBufferGpu> {
        let pipeline = GBufferPipeline::new(ctx, set_layouts, shaders)?;
        Ok(GBufferGpu {
            pipeline,
            targets: self.targets,
        })
    }
}

/// G-buffer 自治 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆管线，再拆附件目标、静态采样器、池与布局。
#[derive(Resource)]
pub struct GBufferGpu {
    pipeline: GBufferPipeline,
    targets: GBufferTargets,
}

impl RenderPackLifecycle for GBufferGpu {
    fn pack_name(&self) -> &'static str {
        "GBufferGpu"
    }

    fn tier(&self) -> RenderPackTier {
        RenderPackTier::Skeleton
    }

    fn resize_idle(&mut self, rc: &ResizeContext<'_>) -> Result<()> {
        self.targets.rebuild_idle(rc.ctx, rc.extent, rc.depth_views)
    }

    fn reload_pipelines_idle(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        r.custom(
            &mut self.pipeline,
            &GBUFFER_WRITE_PIPELINE,
            GBufferPipeline::new,
        )?;
        Ok(())
    }
}

impl GBufferGpu {

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下按新尺寸重建 G-buffer 目标。
    pub fn resize_idle(
        &mut self,
        ctx: &Context,
        extent: vk::Extent2D,
        depth_views: &[vk::ImageView],
    ) -> Result<()> {
        self.targets.rebuild_idle(ctx, extent, depth_views)
    }

    /// 窗口 resize 时按新尺寸与新深度视图重建 G-buffer 目标（幂等，复用静态采样器与描述符池）。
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

    /// 进程级静态共享线性采样器（供后链与颜色校验复用，免越界直抓 `targets()`）。
    #[must_use]
    pub fn sampler(&self) -> vk::Sampler {
        self.targets.sampler()
    }

    /// 第 `slot` 帧槽的四张 G-buffer 颜色附件图像句柄（`[albedo, normal, matparam, emissive]`）。
    #[must_use]
    pub fn gbuffer_images(&self, slot: usize) -> [vk::Image; 4] {
        self.targets.gbuffer_images(slot)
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
