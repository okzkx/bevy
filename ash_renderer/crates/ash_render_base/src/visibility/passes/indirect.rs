//! indirect 命令组装 compute 管线与录制输入（`INSTANCE_SET_DESC` 单集 + 4B push）。

use std::collections::HashSet;

use ash::vk;
use bevy::log::info;

use ash_common::bytes::put_u32;
use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use ash_render_core::core::binding::set_layout::{DescSet, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::compute::ComputePipeline;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff};
use ash_render_core::resident::tables::instance_table::INSTANCE_SET_DESC;

pub(crate) static BUILD_INDIRECT_PIPELINE: PipelineDesc = PipelineDesc {
    label: "build_indirect",
    shader: "build_indirect",
    entries: &[c"cs_main"],
    sets: &[&INSTANCE_SET_DESC],
    push: Some(PushRange {
        stages: vk::ShaderStageFlags::COMPUTE,
        size: INDIRECT_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// compute push 总长（layout 声明 + WGSL `PushBuild` 同源）：count（u32）4B。
const INDIRECT_PUSH_SIZE: u32 = 4;

/// 一帧命令组装 dispatch 的录制输入。
#[derive(Clone, Copy)]
pub struct IndirectDraw {
    pub pass: ComputeHandles,
    /// 4B push：在场行数。
    pub push: [u8; INDIRECT_PUSH_SIZE as usize],
    /// dispatch 组数 = 在场行数向上取整到 workgroup（64）。
    pub groups: u32,
}

/// 命令组装 compute 管线（`INSTANCE_SET_DESC` 单集 + 4B push）。
pub struct IndirectPass {
    pipeline: ComputePipeline,
    /// `limits.maxDrawIndirectCount`：drawCount 硬上界，超界显式报错不截断。
    max_draw_indirect_count: u32,
}

impl IndirectPass {
    /// 创建 indirect 组装 compute 管线。
    ///
    /// # Errors
    /// 配方对账不过，或 shader module / layout / pipeline 创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        let pipeline = ComputePipeline::new(ctx, &BUILD_INDIRECT_PIPELINE, layouts, shaders)?;
        let max_draw_indirect_count = ctx.limits().max_draw_indirect_count;
        info!(
            "indirect 组装管线就绪: build_indirect compute（instance_set + 4B push count）,\
             maxDrawIndirectCount {max_draw_indirect_count}（drawCount 上界，超界显式报错）"
        );
        Ok(Self {
            pipeline,
            max_draw_indirect_count,
        })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        shaders: &ShaderLibrary,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.pipeline.reload_if_affected(
            ctx,
            &BUILD_INDIRECT_PIPELINE,
            layouts,
            shaders,
            dirty,
            rebuilt,
        )
    }

    /// 组一帧 dispatch 输入。
    ///
    /// # Errors
    /// 在场行数超出设备 `maxDrawIndirectCount`。
    pub fn draw(&self, count: u32) -> Result<IndirectDraw> {
        if count > self.max_draw_indirect_count {
            return Err(VulkanError::Capacity(format!(
                "在场行数 {count} 超出 maxDrawIndirectCount {}——indirect drawCount 硬上界,显式报错不截断",
                self.max_draw_indirect_count
            )));
        }
        let mut push = [0u8; INDIRECT_PUSH_SIZE as usize];
        put_u32(&mut push, 0, count);
        Ok(IndirectDraw {
            pass: self.pipeline.handles(),
            push,
            groups: count.div_ceil(64),
        })
    }
}

impl IndirectDraw {
    /// 录制一帧命令组装 dispatch：交接屏障收口命令环（compute 写 → `DRAW_INDIRECT` 读）。
    pub(crate) fn record(
        &self,
        device: &ash::Device,
        command_buffer: vk::CommandBuffer,
        instance_set: DescSet,
    ) {
        unsafe {
            self.pass.record(
                device,
                command_buffer,
                &[instance_set],
                &self.push,
                self.groups,
                Handoff::IndirectCommandRead,
            );
        }
    }
}
