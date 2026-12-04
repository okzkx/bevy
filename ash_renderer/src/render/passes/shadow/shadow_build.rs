//! shadow 命令组装的 compute 段：管线与录制。命令环（×4）与标记环住在
//! [`crate::render::ShadowTargets`]，组装语义见 `shadow_build.wgsl`。

use ash::vk;
use bevy::log::info;

use crate::common::bytes::put_u32;
use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::{DescSet, SetLayouts};
use crate::render::core::binding::shader_abi;
use crate::render::core::device::buffer::BufferHandle;
use crate::render::core::pipeline::compute::ComputePipeline;
use crate::render::core::record::barrier::MemoryBarrierDesc;
use crate::render::core::record::compute::{ComputeHandles, Handoff};
use crate::render::passes::shadow::shadow_map::{SHADOW_COUNTS_SIZE, SHADOW_SET_DESC};
use crate::render::resident::tables::instance_table::INSTANCE_SET_DESC;
use crate::render::Context;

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
    /// 本帧槽压缩计数（DEVICE_LOCAL）：dispatch 前清零，shader 原子累加。
    pub counts: BufferHandle,
    /// 计数回读镜像（host 可见）：dispatch 后从 counts 拷入，shadow_stats 读。
    pub counts_readback: BufferHandle,
    /// true = 压缩命令 + GPU 计数绘制；false = 全量命令（无 drawIndirectCount 时回退）。
    pub compact: bool,
}

/// shadow 命令组装 compute 管线（[instance_set, shadow set] + 4B push）。
#[derive(bevy::prelude::Resource)]
pub struct ShadowBuildPass {
    pipeline: ComputePipeline,
}

impl ShadowBuildPass {
    /// 建管线：layout 借用 instance_set 与 shadow set 布局。
    ///
    /// # Errors
    /// 配方对账不过，或 shader module / layout / pipeline 任一创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        let pipeline = ComputePipeline::new(ctx, &SHADOW_BUILD_PIPELINE, layouts)?;
        info!("shadow 命令组装管线就绪: shadow_build compute（[instance_set, shadow set] + 4B push count）");
        Ok(Self { pipeline })
    }

    /// 组一帧 dispatch 输入：count + compact 打包进 push，组数取整到 workgroup（64）。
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
    /// 录制一帧 shadow 命令组装：清零计数 → 原子压缩 → 交接屏障 → 计数拷回读镜像。
    /// 交接屏障罩住 compute 写命令环/计数 → DRAW_INDIRECT 读（命令环与计数都是独立 buffer，
    /// 各自收口）；标记读依赖由 CullDraw::record 的屏障承担。
    pub(crate) fn record(
        &self,
        device: &ash::Device,
        command_buffer: vk::CommandBuffer,
        instance_set: DescSet,
        shadow_set: DescSet,
    ) {
        unsafe {
            device.cmd_fill_buffer(command_buffer, self.counts.raw(), 0, SHADOW_COUNTS_SIZE, 0);
        }
        // 上一帧 draw 读计数 / 拷贝源 → 本帧清零写；再交给 compute 原子累加。
        unsafe {
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::DRAW_INDIRECT | vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::INDIRECT_COMMAND_READ | vk::AccessFlags::TRANSFER_READ,
                dst_stage: vk::PipelineStageFlags::TRANSFER,
                dst_access: vk::AccessFlags::TRANSFER_WRITE,
            }
            .record(device, command_buffer);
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
        // 计数副本另走 transfer：compute 写完 → transfer 读（draw 侧的 indirect 屏障已录）。
        unsafe {
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::COMPUTE_SHADER,
                src_access: vk::AccessFlags::SHADER_WRITE,
                dst_stage: vk::PipelineStageFlags::TRANSFER,
                dst_access: vk::AccessFlags::TRANSFER_READ,
            }
            .record(device, command_buffer);
        }
        let copy = vk::BufferCopy::default().size(SHADOW_COUNTS_SIZE);
        unsafe {
            device.cmd_copy_buffer(
                command_buffer,
                self.counts.raw(),
                self.counts_readback.raw(),
                std::slice::from_ref(&copy),
            );
        }
    }
}
