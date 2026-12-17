//! 3D 调试绘制自治 GPU 运行时包（[`DebugDrawGpu`]）：
//! 管线在初始化时建立（零显存缓冲），动态线框顶点环仅在首次实际绘制时懒分配，
//! 默认关闭状态下显存增量与绘制耗时均为零。

use std::collections::HashSet;

use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::SetLayouts;
use crate::render::core::binding::shader_overrides::ShaderOverrides;
use crate::render::core::device::context::Context;

use super::config::{DebugLineVertex, DEBUG_LINE_VERTEX_CAPACITY};
use super::passes::{pack_debug_line_push, DebugLineDraw, DebugLinePipeline, DEBUG_LINE_PIPELINE};
use super::resources::DebugLineRing;

/// 3D 调试绘制 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆管线，再拆动态顶点环。
#[derive(Resource)]
pub struct DebugDrawGpu {
    line_pipeline: DebugLinePipeline,
    line_ring: Option<DebugLineRing>,
}

impl DebugDrawGpu {
    /// 创建 3D 调试线框管线（动态顶点环按需懒分配，默认关闭时零显存负担）。
    ///
    /// # Errors
    /// 管线配方对账或 Vulkan 管线创建失败。
    pub fn new(ctx: &Context, set_layouts: &SetLayouts) -> Result<Self> {
        let line_pipeline = DebugLinePipeline::new(ctx, set_layouts)?;
        Ok(Self {
            line_pipeline,
            line_ring: None,
        })
    }

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下按脏着色器集合重建调试绘制管线。
    pub fn reload_pipelines_idle(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
        dirty: &HashSet<String>,
    ) -> Result<Vec<&'static str>> {
        let mut rebuilt = Vec::new();
        if dirty.contains(DEBUG_LINE_PIPELINE.shader.name) {
            self.line_pipeline = DebugLinePipeline::new_with(ctx, layouts, overrides)?;
            rebuilt.push(DEBUG_LINE_PIPELINE.label);
        }
        Ok(rebuilt)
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

    /// 当前已分配的动态线框顶点环总字节数（未启用懒分配前恒为 0）。
    #[must_use]
    pub fn gpu_buffer_bytes(&self) -> u64 {
        self.line_ring.as_ref().map_or(0, DebugLineRing::bytes_total)
    }
}
