//! 阴影 GPU 缓冲族：UBO、DEVICE_LOCAL 标记环、不透明与按需紧凑 MASK 命令环、压缩计数及回读镜像。

use crate::common::error::Result;
use crate::render::core::device::buffer::{BufferHandle, BufferRole, FrameRings, GpuBuffer};
use crate::render::resident::tables::instance_table::{
    INDIRECT_COMMAND_SIZE, MARK_SIZE, OBJECT_TABLE_CAPACITY,
};
use crate::render::Context;

use super::super::config::SHADOW_CASCADES;
use super::uniforms::SHADOW_UBO_SIZE;

/// 压缩计数缓冲字节数（8×u32：前 4 字不透明 c0..3，后 4 字 MASK c0..2 + 预留）。
pub const SHADOW_COUNTS_SIZE: u64 = 32;
/// MASK 族计数在计数缓冲里的字节偏移（第 5 个字）。
pub const SHADOW_MASK_COUNT_OFFSET: u32 = 16;
/// 支持 MASK 镂空裁切的最大级联数（c0..c2，Ultra 上限；c3 恒走实心不分配 MASK 命令环）。
pub const MAX_MASK_CASCADES: usize = 3;
/// 单级 MASK 命令环容量（32,768 条 = 640 KiB/槽，3 级×2 槽仅 3.75 MiB，较原 20 MiB 净省 16.25 MiB）。
pub const MASK_COMMAND_CAPACITY: u32 = 32_768;

/// 阴影热路径全部缓冲（除 UBO 与低频回读镜像外均落 `DEVICE_LOCAL` 显存，彻底退出 PCIe 路径）。
pub struct ShadowBuffers {
    pub(crate) ubos: FrameRings,
    /// 交错阴影剔除标记（`DEVICE_LOCAL`，`shadow_stats` 按需走一次性 staging 回读）。
    pub(crate) marks: FrameRings,
    /// 不透明族命令环（每级联一条帧槽环）。
    pub(crate) commands: Vec<FrameRings>,
    /// MASK 族命令环（仅分配 c0..c2，按 [`MASK_COMMAND_CAPACITY`] 紧凑分配）。
    pub(crate) mask_commands: Vec<FrameRings>,
    /// GPU 原子压缩计数（`DEVICE_LOCAL`）。
    pub(crate) counts: FrameRings,
    /// 计数回读镜像（HOST_VISIBLE，每帧 build 后拷贝 32 B）。
    pub(crate) counts_readback: FrameRings,
}

impl ShadowBuffers {
    /// 创建阴影缓冲族；任一步失败由字段 `Drop` 自动回滚。
    pub fn new(ctx: &Context) -> Result<Self> {
        let sharing = ctx.sharing_families();
        let device = &ctx.device;
        let contract = ctx.memory_contract();
        let capacity = u64::from(OBJECT_TABLE_CAPACITY);
        let mark_size = capacity * SHADOW_CASCADES as u64 * MARK_SIZE;
        let opaque_cmd_size = capacity * INDIRECT_COMMAND_SIZE;
        let mask_cmd_size = u64::from(MASK_COMMAND_CAPACITY) * INDIRECT_COMMAND_SIZE;

        let ubos = FrameRings::with_families(
            device,
            contract,
            u64::from(SHADOW_UBO_SIZE),
            BufferRole::FrameUniform,
            &sharing,
        )?;
        let marks = FrameRings::with_families(
            device,
            contract,
            mark_size,
            BufferRole::DeviceStorage,
            &sharing,
        )?;
        let counts = FrameRings::with_families(
            device,
            contract,
            SHADOW_COUNTS_SIZE,
            BufferRole::ShadowCounts,
            &sharing,
        )?;
        let counts_readback = FrameRings::with_families(
            device,
            contract,
            SHADOW_COUNTS_SIZE,
            BufferRole::Readback,
            &sharing,
        )?;
        let mut commands = Vec::with_capacity(SHADOW_CASCADES);
        for _ in 0..SHADOW_CASCADES {
            commands.push(FrameRings::with_families(
                device,
                contract,
                opaque_cmd_size,
                BufferRole::IndirectCommands,
                &sharing,
            )?);
        }
        let mut mask_commands = Vec::with_capacity(MAX_MASK_CASCADES);
        for _ in 0..MAX_MASK_CASCADES {
            mask_commands.push(FrameRings::with_families(
                device,
                contract,
                mask_cmd_size,
                BufferRole::IndirectCommands,
                &sharing,
            )?);
        }
        Ok(Self {
            ubos,
            marks,
            commands,
            mask_commands,
            counts,
            counts_readback,
        })
    }

    pub fn ubo(&mut self, slot: usize) -> &mut GpuBuffer {
        self.ubos.slot_mut(slot)
    }

    #[must_use]
    pub fn mark_handle(&self, slot: usize) -> BufferHandle {
        self.marks.raw(slot)
    }

    #[must_use]
    pub fn counts(&self, slot: usize) -> BufferHandle {
        self.counts.raw(slot)
    }

    #[must_use]
    pub fn counts_readback(&self, slot: usize) -> BufferHandle {
        self.counts_readback.raw(slot)
    }

    pub fn counts_readback_mut(&mut self, slot: usize) -> &mut GpuBuffer {
        self.counts_readback.slot_mut(slot)
    }

    #[must_use]
    pub fn command(&self, slot: usize, cascade: usize) -> BufferHandle {
        self.commands[cascade].raw(slot)
    }

    #[must_use]
    pub fn mask_command(&self, slot: usize, cascade: usize) -> BufferHandle {
        self.mask_commands[cascade].raw(slot)
    }
}
