//! shadow 命令组装 compute 管线与录制。

use ash::vk;
use bevy::log::info;

use crate::common::bytes::put_u32;
use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::{DescSet, SetLayouts};
use crate::render::core::binding::shader_abi;
use crate::render::core::device::barrier::MemoryBarrierDesc;
use crate::render::core::device::buffer::BufferHandle;
use crate::render::core::pipeline::compute::ComputePipeline;
use crate::render::core::record::compute::{ComputeHandles, Handoff};
use crate::render::resident::tables::instance_table::INSTANCE_SET_DESC;
use crate::render::Context;

use super::super::resources::{SHADOW_COUNTS_SIZE, SHADOW_SET_DESC};

pub(crate) static SHADOW_BUILD_PIPELINE: PipelineDesc = PipelineDesc {
    label: "shadow_build",
    shader: &shader_abi::SHADOW_BUILD,
    entries: &[c"cs_main"],
    sets: &[&INSTANCE_SET_DESC, &SHADOW_SET_DESC],
    push: Some(PushRange {
        stages: vk::ShaderStageFlags::COMPUTE,
        size: SHADOW_BUILD_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// compute push 总长（WGSL `PushBuild` 同源）：count 4B + compact 4B。
const SHADOW_BUILD_PUSH_SIZE: u32 = 8;

/// 一帧 shadow 命令组装 dispatch 的录制输入。
#[derive(Clone, Copy)]
pub struct ShadowBuildDraw {
    pub pass: ComputeHandles,
    pub push: [u8; SHADOW_BUILD_PUSH_SIZE as usize],
    pub groups: u32,
    pub counts: BufferHandle,
    pub counts_readback: BufferHandle,
    pub compact: bool,
}

/// shadow 命令组装 compute 管线（[instance_set, shadow set] + 8B push）。
#[derive(bevy::prelude::Resource)]
pub struct ShadowBuildPass {
    pipeline: ComputePipeline,
}

impl ShadowBuildPass {
    pub fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        let pipeline = ComputePipeline::new(ctx, &SHADOW_BUILD_PIPELINE, layouts)?;
        info!("shadow 命令组装管线就绪: shadow_build compute（[instance_set, shadow set] + 8B push）");
        Ok(Self { pipeline })
    }

    #[must_use]
    pub fn draw(
        &self,
        count: u32,
        compact: bool,
        counts: BufferHandle,
        counts_readback: BufferHandle,
    ) -> ShadowBuildDraw {
        let mut push = [0u8; SHADOW_BUILD_PUSH_SIZE as usize];
        put_u32(&mut push, 0, count);
        put_u32(&mut push, 4, u32::from(compact));
        ShadowBuildDraw {
            pass: self.pipeline.handles(),
            push,
            groups: count.div_ceil(64),
            counts,
            counts_readback,
            compact,
        }
    }
}

impl ShadowBuildDraw {
    /// 录制一帧 shadow 命令组装：WAR 屏障 → 清零计数 → 传输到计算屏障 → 原子压缩 → 拷贝回读镜像。
    pub(crate) fn record(
        &self,
        device: &ash::Device,
        command_buffer: vk::CommandBuffer,
        instance_set: DescSet,
        shadow_set: DescSet,
    ) {
        unsafe {
            // 先等上一轮同槽的 indirect count 读与拷贝读结束，再清零计数（修复原倒置屏障）。
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::DRAW_INDIRECT | vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::INDIRECT_COMMAND_READ | vk::AccessFlags::TRANSFER_READ,
                dst_stage: vk::PipelineStageFlags::TRANSFER,
                dst_access: vk::AccessFlags::TRANSFER_WRITE,
            }
            .record(device, command_buffer);
            device.cmd_fill_buffer(command_buffer, self.counts.raw(), 0, SHADOW_COUNTS_SIZE, 0);
            // 清零写对随后 compute 原子累加可见。
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::TRANSFER_WRITE,
                dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER,
                dst_access: vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
            }
            .record(device, command_buffer);
        }
        self.pass.record(
            device,
            command_buffer,
            &[instance_set, shadow_set],
            &self.push,
            self.groups,
            Handoff::IndirectCommandRead,
        );
        unsafe {
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::COMPUTE_SHADER,
                src_access: vk::AccessFlags::SHADER_WRITE,
                dst_stage: vk::PipelineStageFlags::TRANSFER,
                dst_access: vk::AccessFlags::TRANSFER_READ,
            }
            .record(device, command_buffer);
            let copy = vk::BufferCopy::default().size(SHADOW_COUNTS_SIZE);
            device.cmd_copy_buffer(
                command_buffer,
                self.counts.raw(),
                self.counts_readback.raw(),
                std::slice::from_ref(&copy),
            );
        }
    }
}
