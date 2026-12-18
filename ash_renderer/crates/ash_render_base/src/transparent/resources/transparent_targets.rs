//! 透明命令链的 buffer 与描述符集（每帧槽一份，容量固定，resize 不重建）。
//!
//! 索引列表、深度键、间接命令环与透明行计数全部驻留 `DEVICE_LOCAL` 显存：
//! - 帧首 GPU 侧 `cmd_fill_buffer` 清零 `counts` 并填 `-inf` 至 `keys`，零跨 PCIe 原子争用；
//! - 低频 BRP 诊断通过 `one_shot_readback` 同步安全回读最近已提交帧槽。

use ash::{vk, Device};
use bevy::log::info;

use ash_common::bytes::read_u32_le;
use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::binding::set_layout::{
    BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use ash_render_core::core::binding::storage_sets;
use ash_render_core::core::device::buffer::{BufferHandle, BufferRole, FrameRings};
use ash_render_core::core::device::context::Context;
use ash_render_core::core::device::one_shot_readback::readback_buffer;

use super::super::config::TRANSPARENT_CAPACITY;

const CS: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;

/// 透明命令集：b0 索引列表 / b1 深度键 / b2 命令环 / b3 计数，只给 compute。
pub static TRANSPARENT_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "transparent",
    &[
        BindingDesc::new(0, DescKind::StorageBuffer, CS),
        BindingDesc::new(1, DescKind::StorageBuffer, CS),
        BindingDesc::new(2, DescKind::StorageBuffer, CS),
        BindingDesc::new(3, DescKind::StorageBuffer, CS),
    ],
);

/// 透明命令链，每帧槽一份。容量固定，resize 不重建。
pub struct TransparentTargets {
    device: Device,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    /// 透明行的实例槽号（`DEVICE_LOCAL`）。
    index_lists: FrameRings,
    /// 排序用的视深（`DEVICE_LOCAL`，每帧 GPU 填 `-inf`）。
    keys: FrameRings,
    /// 间接绘制命令，每条 20B（`DEVICE_LOCAL`）。
    commands: FrameRings,
    /// 透明行数（`DEVICE_LOCAL`，每帧 GPU 侧 `cmd_fill_buffer(0)` 清零，collect 原子累加）。
    counts: FrameRings,
}

impl TransparentTargets {
    /// 建到一半失败时，已建的部分由 Drop 回收。
    ///
    /// # Errors
    /// buffer 创建/内存分配/描述符对象创建失败。
    pub fn new(ctx: &Context) -> Result<Self> {
        let sharing = ctx.sharing_families();
        let device = &ctx.device;
        let contract = ctx.memory_contract();
        let capacity = u64::from(TRANSPARENT_CAPACITY);
        let index_lists = FrameRings::with_families(
            device,
            contract,
            capacity * 4,
            BufferRole::DeviceStorage,
            &sharing,
        )?;
        let keys = FrameRings::with_families(
            device,
            contract,
            capacity * 4,
            BufferRole::DeviceStorage,
            &sharing,
        )?;
        let commands = FrameRings::with_families(
            device,
            contract,
            capacity * 20,
            BufferRole::IndirectCommands,
            &sharing,
        )?;
        let counts =
            FrameRings::with_families(device, contract, 4, BufferRole::DeviceStorage, &sharing)?;
        let mut this = Self {
            device: ctx.device.clone(),
            set_layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            sets: Vec::new(),
            index_lists,
            keys,
            commands,
            counts,
        };
        let mut slots =
            Vec::with_capacity(ash_render_core::core::device::context::MAX_FRAMES_IN_FLIGHT);
        for slot in 0..ash_render_core::core::device::context::MAX_FRAMES_IN_FLIGHT {
            slots.push([
                this.index_lists.raw(slot),
                this.keys.raw(slot),
                this.commands.raw(slot),
                this.counts.raw(slot),
            ]);
        }
        this.set_layout = TRANSPARENT_SET_DESC.create(&ctx.device)?;
        (this.pool, this.sets) = unsafe {
            storage_sets::create_sets(&ctx.device, &TRANSPARENT_SET_DESC, this.set_layout, &slots)
        }?;
        info!(
            "透明命令链就绪: 透明行容量 {TRANSPARENT_CAPACITY}（索引/键列表 + 命令环 + DEVICE_LOCAL 计数）× {} 帧槽",
            this.sets.len(),
        );
        Ok(this)
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        SetLayout::new(&TRANSPARENT_SET_DESC, self.set_layout)
    }

    #[must_use]
    pub fn frame_set(&self, slot: usize) -> DescSet {
        DescSet::new(&TRANSPARENT_SET_DESC, self.sets[slot % self.sets.len()])
    }

    #[must_use]
    pub fn command_buffer(&self, slot: usize) -> BufferHandle {
        self.commands.raw(slot)
    }

    /// 第 `slot` 帧槽的深度键 buffer（每帧先由 GPU 填 `-inf`）。
    #[must_use]
    pub fn key_buffer(&self, slot: usize) -> BufferHandle {
        self.keys.raw(slot)
    }

    /// 第 `slot` 帧槽的透明行计数 buffer（每帧先由 GPU 填 0）。
    #[must_use]
    pub fn count_buffer(&self, slot: usize) -> BufferHandle {
        self.counts.raw(slot)
    }

    /// 低频 BRP 诊断同步回读第 `slot` 帧槽的透明行计数。
    ///
    /// # Errors
    /// 回读提交失败或解码失败。
    pub fn readback_count(&self, ctx: &Context, slot: usize) -> Result<u32> {
        let mut bytes = [0u8; 4];
        readback_buffer(ctx, self.counts.raw(slot), &mut bytes)?;
        read_u32_le(&bytes, 0).ok_or_else(|| VulkanError::Contract("透明行计数回读解码失败".into()))
    }

    /// 低频 BRP 诊断同步回读第 `slot` 帧槽的索引列表和深度键。
    ///
    /// # Errors
    /// 读回提交失败（设备丢失等）。
    pub fn readback_sort(
        &self,
        ctx: &Context,
        slot: usize,
        indices: &mut [u8],
        keys: &mut [u8],
    ) -> Result<()> {
        readback_buffer(ctx, self.index_lists.raw(slot), indices)?;
        readback_buffer(ctx, self.keys.raw(slot), keys)
    }
}

impl Drop for TransparentTargets {
    fn drop(&mut self) {
        unsafe {
            if self.pool != vk::DescriptorPool::null() {
                self.device.destroy_descriptor_pool(self.pool, None);
            }
            if self.set_layout != vk::DescriptorSetLayout::null() {
                self.device
                    .destroy_descriptor_set_layout(self.set_layout, None);
            }
        }
    }
}
