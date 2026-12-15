//! 阴影深度图目标与描述符集：四级联深度图 + 缓冲绑定 + 逐级联初始化状态跟踪。

use ash::{vk, Device};
use bevy::log::info;

use crate::common::error::{Result, VulkanError};
use crate::render::core::binding::descriptor_writer::DescriptorWriter;
use crate::render::core::binding::set_layout::{
    stages, BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use crate::render::core::device::buffer::{BufferHandle, GpuBuffer};
use crate::render::core::target::depth::DepthTarget;
use crate::render::{Context, MAX_FRAMES_IN_FLIGHT};

use super::super::config::{SHADOW_CASCADES, SHADOW_FAR_MAP_SIZE, SHADOW_MAP_SIZE};
use super::buffers::{ShadowBuffers, MAX_MASK_CASCADES, SHADOW_COUNTS_SIZE};
use super::uniforms::SHADOW_UBO_SIZE;

pub const SHADOW_BINDING_UNIFORM: u32 = 0;
pub const SHADOW_BINDING_MAP0: u32 = 1;
pub const SHADOW_BINDING_MARK0: u32 = 5;
pub const SHADOW_BINDING_CMD0: u32 = 6;
/// MASK 行命令环（b10..b12，仅覆盖 c0..c2）。
pub const SHADOW_BINDING_MASK_CMD0: u32 = 10;
/// 压缩计数（b13）：8×u32，不透明 c0..3 + MASK c0..2。
pub const SHADOW_BINDING_COUNTS: u32 = 13;

const _: () = assert!(
    SHADOW_CASCADES == 4 && MAX_MASK_CASCADES == 3,
    "SHADOW_SET_DESC 按 4 级不透明 + 3 级 MASK 逐个列 binding"
);
const CS: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;
const FS: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;

/// shadow 集：b0 UBO / b1..b4 级联深度图（仅片元消费）/ b5 DEVICE_LOCAL 标记 /
/// b6..b9 不透明命令环 / b10..b12 MASK 命令环 / b13 压缩计数。
pub(crate) static SHADOW_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "shadow",
    &[
        BindingDesc::new(
            SHADOW_BINDING_UNIFORM,
            DescKind::UniformBuffer,
            stages(&[vk::ShaderStageFlags::VERTEX, FS, CS]),
        ),
        BindingDesc::new(SHADOW_BINDING_MAP0, DescKind::SampledImage, FS),
        BindingDesc::new(SHADOW_BINDING_MAP0 + 1, DescKind::SampledImage, FS),
        BindingDesc::new(SHADOW_BINDING_MAP0 + 2, DescKind::SampledImage, FS),
        BindingDesc::new(SHADOW_BINDING_MAP0 + 3, DescKind::SampledImage, FS),
        BindingDesc::new(SHADOW_BINDING_MARK0, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0 + 1, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0 + 2, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0 + 3, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_MASK_CMD0, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_MASK_CMD0 + 1, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_MASK_CMD0 + 2, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_COUNTS, DescKind::StorageBuffer, CS),
    ],
);

/// shadow 资源族（深度图 + 缓冲族 + 描述符集）。
#[derive(bevy::prelude::Resource)]
pub struct ShadowTargets {
    device: Device,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    maps: Vec<DepthTarget>,
    buffers: ShadowBuffers,
    compact: bool,
    /// 各级联深度图是否已完成首次布局迁移（进入 `SHADER_READ_ONLY_OPTIMAL`）。
    initialized: [bool; SHADOW_CASCADES],
}

impl ShadowTargets {
    /// 创建深度图、缓冲族与帧槽描述符集。
    pub fn new(ctx: &Context) -> Result<Self> {
        let maps = (0..SHADOW_CASCADES)
            .map(|c| {
                let map_size = if c == SHADOW_CASCADES - 1 {
                    SHADOW_FAR_MAP_SIZE
                } else {
                    SHADOW_MAP_SIZE
                };
                let extent = vk::Extent2D {
                    width: map_size,
                    height: map_size,
                };
                DepthTarget::new(ctx, extent)
                    .map_err(|e| VulkanError::Init(format!("cascade {c} 深度图创建失败: {e}")))
            })
            .collect::<Result<Vec<_>>>()?;
        let buffers = ShadowBuffers::new(ctx)?;
        let mut this = Self {
            device: ctx.device.clone(),
            set_layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            sets: Vec::new(),
            maps,
            buffers,
            compact: ctx.draw_indirect_count_supported(),
            initialized: [false; SHADOW_CASCADES],
        };
        this.build_descriptors(ctx)?;
        info!(
            "shadow 资源就绪: {SHADOW_CASCADES} 级联 × 近 {SHADOW_MAP_SIZE}² / 远 {SHADOW_FAR_MAP_SIZE}² D32（reverse-Z clear 0）\
             × {} 帧槽（UBO {SHADOW_UBO_SIZE}B / DEVICE_LOCAL 标记 / 不透明×4 + 紧凑 MASK×{MAX_MASK_CASCADES} 命令环 / 计数 {SHADOW_COUNTS_SIZE}B；drawIndirectCount={}）",
            MAX_FRAMES_IN_FLIGHT,
            this.compact,
        );
        Ok(this)
    }

    fn build_descriptors(&mut self, ctx: &Context) -> Result<()> {
        let slots = MAX_FRAMES_IN_FLIGHT;
        let device = &ctx.device;
        self.set_layout = SHADOW_SET_DESC.create(device)?;
        let pool_sizes = SHADOW_SET_DESC.pool_sizes_vec(slots as u32);
        let set_layouts = vec![self.set_layout; slots];
        unsafe {
            self.pool = device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(slots as u32)
                    .pool_sizes(&pool_sizes),
                None,
            )?;
            self.sets = device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.pool)
                    .set_layouts(&set_layouts),
            )?;
        }
        for slot in 0..slots {
            let mut writer = DescriptorWriter::new(&SHADOW_SET_DESC, self.sets[slot]);
            writer.buffer(
                SHADOW_BINDING_UNIFORM,
                self.buffers.ubos.raw(slot),
                0,
                vk::WHOLE_SIZE,
            );
            for (c, map) in self.maps.iter().enumerate() {
                writer.image(
                    SHADOW_BINDING_MAP0 + c as u32,
                    map.view,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                );
            }
            writer.buffer(
                SHADOW_BINDING_MARK0,
                self.buffers.marks.raw(slot),
                0,
                vk::WHOLE_SIZE,
            );
            writer.buffer(
                SHADOW_BINDING_COUNTS,
                self.buffers.counts.raw(slot),
                0,
                vk::WHOLE_SIZE,
            );
            for c in 0..SHADOW_CASCADES {
                writer.buffer(
                    SHADOW_BINDING_CMD0 + c as u32,
                    self.buffers.commands[c].raw(slot),
                    0,
                    vk::WHOLE_SIZE,
                );
            }
            for c in 0..MAX_MASK_CASCADES {
                writer.buffer(
                    SHADOW_BINDING_MASK_CMD0 + c as u32,
                    self.buffers.mask_commands[c].raw(slot),
                    0,
                    vk::WHOLE_SIZE,
                );
            }
            writer.submit(device)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        SetLayout::new(&SHADOW_SET_DESC, self.set_layout)
    }

    #[must_use]
    pub fn frame_set(&self, slot: usize) -> DescSet {
        DescSet::new(&SHADOW_SET_DESC, self.sets[slot])
    }

    pub fn ubo(&mut self, slot: usize) -> &mut GpuBuffer {
        self.buffers.ubo(slot)
    }

    #[must_use]
    pub fn mark_handle(&self, slot: usize) -> BufferHandle {
        self.buffers.mark_handle(slot)
    }

    #[must_use]
    pub fn counts(&self, slot: usize) -> BufferHandle {
        self.buffers.counts(slot)
    }

    #[must_use]
    pub fn counts_readback(&self, slot: usize) -> BufferHandle {
        self.buffers.counts_readback(slot)
    }

    pub fn counts_readback_mut(&mut self, slot: usize) -> &mut GpuBuffer {
        self.buffers.counts_readback_mut(slot)
    }

    #[must_use]
    pub fn compact(&self) -> bool {
        self.compact
    }

    pub fn set_compact(&mut self, compact: bool) {
        self.compact = compact;
    }

    #[must_use]
    pub fn command(&self, slot: usize, cascade: usize) -> BufferHandle {
        self.buffers.command(slot, cascade)
    }

    #[must_use]
    pub fn mask_command(&self, slot: usize, cascade: usize) -> BufferHandle {
        self.buffers.mask_command(slot, cascade)
    }

    #[must_use]
    pub fn map_view(&self, cascade: usize) -> vk::ImageView {
        self.maps[cascade].view
    }

    #[must_use]
    pub fn map_image(&self, cascade: usize) -> vk::Image {
        self.maps[cascade].image
    }

    /// 取出本帧尚需首次布局迁移的级联掩码，并标记为已初始化（后续跳过帧零屏障零写入）。
    pub fn take_uninitialized_mask(&mut self) -> u8 {
        let mut mask = 0u8;
        for (c, init) in self.initialized.iter_mut().enumerate() {
            if !*init {
                mask |= 1u8 << c;
                *init = true;
            }
        }
        mask
    }
}

impl Drop for ShadowTargets {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device
                .destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}
