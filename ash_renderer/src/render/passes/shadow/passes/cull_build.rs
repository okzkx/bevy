//! shadow 命令组装 compute 管线与录制。

use std::collections::HashSet;

use ash::vk;
use bevy::log::info;

use crate::common::bytes::{put_f32, put_u32};
use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::{DescSet, SetLayouts};
use crate::render::core::binding::shader_abi;
use crate::render::core::binding::shader_overrides::ShaderOverrides;
use crate::render::core::device::barrier::MemoryBarrierDesc;
use crate::render::core::device::buffer::BufferHandle;
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::compute::ComputePipeline;
use crate::render::core::record::compute::{ComputeHandles, Handoff};
use crate::render::resident::tables::instance_table::INSTANCE_SET_DESC;

use super::super::config::SHADOW_CASCADES;
use super::super::resources::{
    MAX_MASK_CASCADES, SHADOW_COUNTS_SIZE, SHADOW_DOUBLE_SIDED_COUNT_OFFSET,
    SHADOW_MASK_COUNT_OFFSET, SHADOW_SET_DESC,
};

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

/// compute push 总长（WGSL `PushShadowBuild` 同源）：
/// count(0) + compact(4) + dirty_mask(8) + mask_cascades(12) + min_caster_texels(16) + backface_culling(20) = 24B。
const SHADOW_BUILD_PUSH_SIZE: u32 = 24;

/// 一帧 shadow 独立剔除与命令组装 dispatch 的录制输入。
#[derive(Clone, Copy)]
pub struct ShadowBuildDraw {
    pub pass: ComputeHandles,
    pub push: [u8; SHADOW_BUILD_PUSH_SIZE as usize],
    pub groups: u32,
    pub counts: BufferHandle,
    pub counts_readback: BufferHandle,
    pub compact: bool,
    pub dirty_mask: u8,
}

/// shadow 命令组装 compute 管线（[instance_set, shadow set] + 24B push）。
pub struct ShadowBuildPass {
    pipeline: ComputePipeline,
}

/// `ShadowBuildPass::draw` 参数束。
#[derive(Clone, Copy)]
pub struct ShadowBuildParams {
    pub count: u32,
    pub compact: bool,
    pub dirty_mask: u8,
    pub mask_cascades: u32,
    pub min_caster_texels: f32,
    /// 开启硬件背面剔除时，将双面不透明实例分流至独立无剔除命令环。
    pub backface_culling: bool,
    pub counts: BufferHandle,
    pub counts_readback: BufferHandle,
}

fn pack_shadow_build_push(p: &ShadowBuildParams) -> [u8; SHADOW_BUILD_PUSH_SIZE as usize] {
    let mut push = [0u8; SHADOW_BUILD_PUSH_SIZE as usize];
    put_u32(&mut push, 0, p.count);
    put_u32(&mut push, 4, u32::from(p.compact));
    put_u32(&mut push, 8, u32::from(p.dirty_mask));
    put_u32(&mut push, 12, p.mask_cascades);
    put_f32(&mut push, 16, p.min_caster_texels);
    put_u32(&mut push, 20, u32::from(p.backface_culling));
    push
}

impl ShadowBuildPass {
    pub fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        let pipeline = ComputePipeline::new(ctx, &SHADOW_BUILD_PIPELINE, layouts)?;
        info!("shadow 命令组装管线就绪: shadow_build compute（[instance_set, shadow set] + 24B push）");
        Ok(Self { pipeline })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.pipeline.reload_if_affected(
            ctx,
            &SHADOW_BUILD_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )
    }

    #[must_use]
    pub fn draw(&self, p: ShadowBuildParams) -> ShadowBuildDraw {
        ShadowBuildDraw {
            pass: self.pipeline.handles(),
            push: pack_shadow_build_push(&p),
            groups: p.count.div_ceil(64),
            counts: p.counts,
            counts_readback: p.counts_readback,
            compact: p.compact,
            dirty_mask: p.dirty_mask,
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
        if self.dirty_mask == 0 {
            return;
        }
        unsafe {
            // 先等上一轮同槽的 indirect count 读与拷贝读结束，再只清零脏级联计数。
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::DRAW_INDIRECT | vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::INDIRECT_COMMAND_READ | vk::AccessFlags::TRANSFER_READ,
                dst_stage: vk::PipelineStageFlags::TRANSFER,
                dst_access: vk::AccessFlags::TRANSFER_WRITE,
            }
            .record(device, command_buffer);
            for c in 0..(SHADOW_CASCADES as u32) {
                if (self.dirty_mask & (1u8 << c)) != 0 {
                    // 单面/主不透明（0..4）+ 双面不透明（4..8）同步清零，切换 backface_culling 不留脏计数。
                    device.cmd_fill_buffer(
                        command_buffer,
                        self.counts.raw(),
                        u64::from(c) * 4,
                        4,
                        0,
                    );
                    device.cmd_fill_buffer(
                        command_buffer,
                        self.counts.raw(),
                        u64::from(SHADOW_DOUBLE_SIDED_COUNT_OFFSET) + u64::from(c) * 4,
                        4,
                        0,
                    );
                    if (c as usize) < MAX_MASK_CASCADES {
                        device.cmd_fill_buffer(
                            command_buffer,
                            self.counts.raw(),
                            u64::from(SHADOW_MASK_COUNT_OFFSET) + u64::from(c) * 4,
                            4,
                            0,
                        );
                    } else {
                        // 第 11 预留字（c3 无 MASK）一并置 0，确保整块 48B 回读零未初始化字节。
                        device.cmd_fill_buffer(
                            command_buffer,
                            self.counts.raw(),
                            u64::from(SHADOW_MASK_COUNT_OFFSET) + u64::from(c) * 4,
                            4,
                            0,
                        );
                    }
                }
            }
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
            // 确保拷贝结果对随后主机读回镜像可见（闭合 SyncVal TRANSFER_WRITE → HOST_READ）。
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::TRANSFER_WRITE,
                dst_stage: vk::PipelineStageFlags::HOST,
                dst_access: vk::AccessFlags::HOST_READ,
            }
            .record(device, command_buffer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::bytes::{read_f32_le, read_u32_le};

    #[test]
    fn pack_push_places_backface_culling_at_offset_20() {
        let null = BufferHandle::new(vk::Buffer::null());
        let bytes = pack_shadow_build_push(&ShadowBuildParams {
            count: 7159,
            compact: true,
            dirty_mask: 0b1011,
            mask_cascades: 2,
            min_caster_texels: 1.25,
            backface_culling: true,
            counts: null,
            counts_readback: null,
        });
        assert_eq!(bytes.len(), SHADOW_BUILD_PUSH_SIZE as usize);
        assert_eq!(read_u32_le(&bytes, 0), Some(7159));
        assert_eq!(read_u32_le(&bytes, 4), Some(1));
        assert_eq!(read_u32_le(&bytes, 8), Some(0b1011));
        assert_eq!(read_u32_le(&bytes, 12), Some(2));
        assert_eq!(read_f32_le(&bytes, 16), Some(1.25));
        assert_eq!(read_u32_le(&bytes, 20), Some(1));

        let off = pack_shadow_build_push(&ShadowBuildParams {
            count: 103,
            compact: false,
            dirty_mask: 0b1111,
            mask_cascades: 3,
            min_caster_texels: 0.0,
            backface_culling: false,
            counts: null,
            counts_readback: null,
        });
        assert_eq!(read_u32_le(&off, 20), Some(0));
    }
}
