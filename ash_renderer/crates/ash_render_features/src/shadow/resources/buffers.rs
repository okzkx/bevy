//! 阴影 GPU 缓冲族：UBO、DEVICE_LOCAL 标记环、单面/双面不透明与按需紧凑 MASK 命令环、压缩计数及回读镜像。

use ash::vk;

use ash_render_core::core::device::buffer::{BufferHandle, BufferRole, FrameRings, GpuBuffer};
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use ash_render_core::core::device::one_shot_readback::fill_device_buffer_ranges;
use ash_render_core::error::Result;
use ash_render_core::resident::tables::instance_table::{
    INDIRECT_COMMAND_SIZE, MARK_SIZE, OBJECT_TABLE_CAPACITY,
};

use super::super::config::SHADOW_CASCADES;
use super::uniforms::SHADOW_UBO_SIZE;

/// 压缩计数缓冲字数（12×u32：0..4 单面不透明 c0..3、4..8 双面不透明 c0..3、8..11 MASK c0..2、11 预留）。
pub const SHADOW_COUNTS_WORDS: usize = 12;
/// 压缩计数缓冲字节数（48 B）。
pub const SHADOW_COUNTS_SIZE: u64 = (SHADOW_COUNTS_WORDS as u64) * 4;
/// 双面不透明族计数在计数缓冲里的字节偏移（第 5 个字）。
pub const SHADOW_DOUBLE_SIDED_COUNT_OFFSET: u32 = 16;
/// MASK 族计数在计数缓冲里的字节偏移（第 9 个字）。
pub const SHADOW_MASK_COUNT_OFFSET: u32 = 32;
/// 支持 MASK 镂空裁切的最大级联数（c0..c2，Ultra 上限；c3 恒走实心不分配 MASK 命令环）。
pub const MAX_MASK_CASCADES: usize = 3;
/// 单级双面不透明命令环容量（32,768 条 = 640 KiB/槽，4 级×2 槽共 5.0 MiB）。
pub const DOUBLE_SIDED_COMMAND_CAPACITY: u32 = 32_768;
/// 单级 MASK 命令环容量（32,768 条 = 640 KiB/槽，3 级×2 槽仅 3.75 MiB）。
pub const MASK_COMMAND_CAPACITY: u32 = 32_768;

const _: () = assert!(
    SHADOW_COUNTS_SIZE == 48
        && SHADOW_DOUBLE_SIDED_COUNT_OFFSET == (SHADOW_CASCADES as u32) * 4
        && SHADOW_MASK_COUNT_OFFSET == (SHADOW_CASCADES as u32) * 8
        && SHADOW_COUNTS_WORDS == SHADOW_CASCADES * 2 + MAX_MASK_CASCADES + 1,
    "阴影 12×u32 计数布局须与 shadow_build.wgsl / depth_pass / stats 同源"
);

/// 阴影热路径全部缓冲（除 UBO 与低频回读镜像外均落 `DEVICE_LOCAL` 显存，彻底退出 PCIe 路径）。
pub struct ShadowBuffers {
    pub(crate) ubos: FrameRings,
    /// 交错阴影剔除标记（`DEVICE_LOCAL`，`shadow_stats` 按需走一次性 staging 回读）。
    pub(crate) marks: FrameRings,
    /// 单面不透明族命令环（开启背面剔除时仅收单面；关闭时收全部不透明，每级联一条帧槽环）。
    pub(crate) commands: Vec<FrameRings>,
    /// 双面不透明族命令环（开启背面剔除时收 `MATERIAL_FLAG_DOUBLE_SIDED` 不透明及远级联实心回退，覆盖全 4 级 c0..c3）。
    pub(crate) double_sided_commands: Vec<FrameRings>,
    /// MASK 族命令环（仅分配 c0..c2，按 [`MASK_COMMAND_CAPACITY`] 紧凑分配）。
    pub(crate) mask_commands: Vec<FrameRings>,
    /// GPU 原子压缩计数（`DEVICE_LOCAL`）。
    pub(crate) counts: FrameRings,
    /// 计数回读镜像（HOST_VISIBLE，每帧 build 后拷贝 48 B）。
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
        let ds_cmd_size = u64::from(DOUBLE_SIDED_COMMAND_CAPACITY) * INDIRECT_COMMAND_SIZE;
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
        let mut counts_readback = FrameRings::with_families(
            device,
            contract,
            SHADOW_COUNTS_SIZE,
            BufferRole::Readback,
            &sharing,
        )?;
        // 预先清零主机镜像与设备侧 counts/marks，消除未建槽读回未初始化显存垃圾。
        for buf in counts_readback.iter_mut() {
            buf.write(0, &[0u8; SHADOW_COUNTS_SIZE as usize])?;
        }
        let mut fills = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT * 2);
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            fills.push((counts.raw(slot).raw(), 0, vk::WHOLE_SIZE, 0));
            fills.push((marks.raw(slot).raw(), 0, vk::WHOLE_SIZE, 0));
        }
        fill_device_buffer_ranges(ctx, &fills)?;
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
        let mut double_sided_commands = Vec::with_capacity(SHADOW_CASCADES);
        for _ in 0..SHADOW_CASCADES {
            double_sided_commands.push(FrameRings::with_families(
                device,
                contract,
                ds_cmd_size,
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
            double_sided_commands,
            mask_commands,
            counts,
            counts_readback,
        })
    }

    pub fn ubo(&mut self, slot: usize) -> &mut GpuBuffer {
        self.ubos.slot_mut(slot)
    }

    #[must_use]
    pub fn ubo_ref(&self, slot: usize) -> &GpuBuffer {
        self.ubos.slot(slot)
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

    #[must_use]
    pub fn counts_readback_ref(&self, slot: usize) -> &GpuBuffer {
        self.counts_readback.slot(slot)
    }

    #[must_use]
    pub fn command(&self, slot: usize, cascade: usize) -> BufferHandle {
        self.commands[cascade].raw(slot)
    }

    #[must_use]
    pub fn double_sided_command(&self, slot: usize, cascade: usize) -> BufferHandle {
        self.double_sided_commands[cascade].raw(slot)
    }

    #[must_use]
    pub fn mask_command(&self, slot: usize, cascade: usize) -> BufferHandle {
        self.mask_commands[cascade].raw(slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash_render_core::core::device::context::MAX_FRAMES_IN_FLIGHT;

    #[test]
    fn double_sided_ring_layout_and_vram_budget_match_contract() {
        assert_eq!(SHADOW_COUNTS_WORDS, 12);
        assert_eq!(SHADOW_COUNTS_SIZE, 48);
        assert_eq!(SHADOW_DOUBLE_SIDED_COUNT_OFFSET, 16);
        assert_eq!(SHADOW_MASK_COUNT_OFFSET, 32);
        let ds_bytes_total = u64::from(DOUBLE_SIDED_COMMAND_CAPACITY)
            * INDIRECT_COMMAND_SIZE
            * SHADOW_CASCADES as u64
            * MAX_FRAMES_IN_FLIGHT as u64;
        assert_eq!(ds_bytes_total, 5 * 1024 * 1024);
        assert!(ds_bytes_total <= 6 * 1024 * 1024);
    }
}
