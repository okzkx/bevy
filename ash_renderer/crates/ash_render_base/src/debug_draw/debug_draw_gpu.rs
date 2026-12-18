//! 3D 调试绘制与选中描边自治 GPU 运行时包（[`DebugDrawStage`] / [`DebugDrawGpu`]）：
//! - 启动阶段 A 仅建立剪影掩码描述符集布局（零显存分配）；
//! - 启动阶段 B 创建 3D 调试线框管线 + 选中描边剪影/合成两条管线；
//! - 动态线框顶点环与单通道剪影掩码图均按需懒分配，默认关闭/未选中态零显存负担、零绘制耗时。

use ash::vk;
use bevy::prelude::Resource;

use ash_render_core::error::Result;
use ash_render_core::core::binding::set_layout::{SetLayout, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::core::pipeline::render_pack_lifecycle::{
    RenderPackLifecycle, RenderPackTier, ResizeContext,
};

use super::config::{
    DebugLineVertex, OutlinePrimitiveDraw, OutlineSettings, DEBUG_LINE_VERTEX_CAPACITY,
};
use super::passes::{
    pack_debug_line_push, pack_outline_composite_push, pack_outline_mask_push, DebugLineDraw,
    DebugLinePipeline, OutlineCompositePipeline, OutlineFrameDraw, OutlineMaskPipeline,
    DEBUG_LINE_PIPELINE, OUTLINE_COMPOSITE_PIPELINE, OUTLINE_MASK_PIPELINE,
};
use super::resources::{DebugLineRing, OutlineTargets};

/// 3D 调试绘制与选中描边阶段 A 产物（交出 `OUTLINE_MASK_SET_DESC` 布局，零显存分配）。
pub struct DebugDrawStage {
    outline_targets: OutlineTargets,
}

impl DebugDrawStage {
    /// 阶段 A：创建剪影掩码描述符集布局（零图像/缓冲分配）。
    ///
    /// # Errors
    /// 描述符集布局创建失败。
    pub fn new(ctx: &Context) -> Result<Self> {
        let outline_targets = OutlineTargets::new(ctx)?;
        Ok(Self { outline_targets })
    }

    #[must_use]
    pub fn layouts(&self) -> [SetLayout; 1] {
        [self.outline_targets.set_layout()]
    }

    /// 阶段 B：接入 `SetLayouts` 建 3 条图形管线，产出自治资源 [`DebugDrawGpu`]。
    ///
    /// # Errors
    /// 管线配方对账或 Vulkan 管线创建失败。
    pub fn finish(
        self,
        ctx: &Context,
        set_layouts: &SetLayouts,
        shaders: &ShaderLibrary,
    ) -> Result<DebugDrawGpu> {
        let line_pipeline = DebugLinePipeline::new(ctx, set_layouts, shaders)?;
        let outline_mask_pipeline = OutlineMaskPipeline::new(ctx, set_layouts, shaders)?;
        let outline_composite_pipeline = OutlineCompositePipeline::new(ctx, set_layouts, shaders)?;
        Ok(DebugDrawGpu {
            line_pipeline,
            outline_mask_pipeline,
            outline_composite_pipeline,
            line_ring: None,
            outline_targets: self.outline_targets,
        })
    }
}

/// 3D 调试绘制与选中描边 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆三条管线，再拆动态线框环与剪影掩码目标。
#[derive(Resource)]
pub struct DebugDrawGpu {
    line_pipeline: DebugLinePipeline,
    outline_mask_pipeline: OutlineMaskPipeline,
    outline_composite_pipeline: OutlineCompositePipeline,
    line_ring: Option<DebugLineRing>,
    outline_targets: OutlineTargets,
}

impl RenderPackLifecycle for DebugDrawGpu {
    fn pack_name(&self) -> &'static str {
        "DebugDrawGpu"
    }

    fn tier(&self) -> RenderPackTier {
        RenderPackTier::DebugShell
    }

    fn resize_idle(&mut self, rc: &ResizeContext<'_>) -> Result<()> {
        self.outline_targets.resize_idle(rc.ctx, rc.extent)
    }

    fn reload_pipelines_idle(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        r.custom(
            &mut self.line_pipeline,
            &DEBUG_LINE_PIPELINE,
            DebugLinePipeline::new,
        )?;
        r.custom(
            &mut self.outline_mask_pipeline,
            &OUTLINE_MASK_PIPELINE,
            OutlineMaskPipeline::new,
        )?;
        r.custom(
            &mut self.outline_composite_pipeline,
            &OUTLINE_COMPOSITE_PIPELINE,
            OutlineCompositePipeline::new,
        )?;
        Ok(())
    }
}

impl DebugDrawGpu {

    /// 窗口 resize 回调（调用方已 `device_wait_idle`）：未分配零开销，已分配同步重建剪影掩码。
    ///
    /// # Errors
    /// 剪影掩码重建失败。
    pub fn resize_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.outline_targets.resize_idle(ctx, extent)
    }

    /// 写入本帧槽线框顶点并产出录制束；无有效线段时返回 `None` 且不触发懒分配。
    ///
    /// # Errors
    /// 懒分配或动态顶点缓冲写入失败。
    pub fn prepare_lines(
        &mut self,
        ctx: &Context,
        slot: usize,
        extent: vk::Extent2D,
        occluded_alpha: f32,
        vertices: &[DebugLineVertex],
    ) -> Result<Option<DebugLineDraw>> {
        let count = (vertices.len().min(DEBUG_LINE_VERTEX_CAPACITY)) & !1;
        if count < 2 {
            return Ok(None);
        }
        let ring = match &mut self.line_ring {
            Some(r) => r,
            None => self.line_ring.insert(DebugLineRing::new(ctx)?),
        };
        ring.write(slot, &vertices[..count])?;
        Ok(Some(DebugLineDraw {
            pipeline: self.line_pipeline.rec(),
            vertex_buffer: ring.buffer(slot),
            vertex_count: count as u32,
            push: pack_debug_line_push(extent, occluded_alpha),
        }))
    }

    /// 准备本帧选中物体外轮廓录制束；总开关关或无选中图元时直接返回 `None` 且不触发掩码懒分配。
    ///
    /// # Errors
    /// 首次选中时剪影掩码懒分配或描述符写入失败。
    pub fn prepare_outline(
        &mut self,
        ctx: &Context,
        slot: usize,
        extent: vk::Extent2D,
        settings: OutlineSettings,
        primitives: Vec<OutlinePrimitiveDraw>,
        composite_scissor: vk::Rect2D,
    ) -> Result<Option<OutlineFrameDraw>> {
        if !settings.enabled || primitives.is_empty() || extent.width == 0 || extent.height == 0 {
            return Ok(None);
        }
        self.outline_targets.ensure_allocated(ctx, extent)?;
        let Some((mask_image, mask_view, mask_set)) = self.outline_targets.slot_handles(slot)
        else {
            return Ok(None);
        };
        Ok(Some(OutlineFrameDraw {
            mask_pipeline: self.outline_mask_pipeline.rec(),
            composite_pipeline: self.outline_composite_pipeline.rec(),
            mask_image,
            mask_view,
            mask_set,
            primitives,
            mask_push: pack_outline_mask_push(extent),
            composite_push: pack_outline_composite_push(extent, settings),
            composite_scissor,
        }))
    }

    /// 当前已分配的动态线框顶点环总字节数（未启用懒分配前恒为 0）。
    #[must_use]
    pub fn gpu_buffer_bytes(&self) -> u64 {
        self.line_ring.as_ref().map_or(0, DebugLineRing::bytes_total)
    }

    /// 当前已分配的选中描边剪影掩码总字节数（首次选中前恒为 0）。
    #[must_use]
    pub fn outline_mask_gpu_bytes(&self) -> u64 {
        self.outline_targets.gpu_bytes()
    }
}
