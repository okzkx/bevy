//! 阴影资源总成：5 层深度数组 + 硬件比较采样器 + 缓冲族 + 屏幕遮罩目标族 + 描述符集。

use ash::{vk, Device};
use bevy::log::info;

use crate::common::error::Result;
use crate::render::core::binding::descriptor_writer::DescriptorWriter;
use crate::render::core::binding::set_layout::{
    stages, BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use crate::render::core::device::buffer::{BufferHandle, GpuBuffer};
use crate::render::{core::device::context::Context, core::device::context::MAX_FRAMES_IN_FLIGHT};

use super::super::config::{ShadowQuality, ShadowQualityPreset, SHADOW_CASCADES};
use super::buffers::{ShadowBuffers, MAX_MASK_CASCADES, SHADOW_COUNTS_SIZE};
use super::depth_array::{ShadowDepthArray, SHADOW_ARRAY_LAYERS};
use super::mask_targets::ShadowMaskTargets;
use super::uniforms::SHADOW_UBO_SIZE;

pub const SHADOW_BINDING_UNIFORM: u32 = 0;
/// 5 层深度数组采样视图（`texture_depth_2d_array`）。
pub const SHADOW_BINDING_MAP_ARRAY: u32 = 1;
/// 硬件深度比较采样器（`sampler_comparison`，`CompareOp::GREATER_OR_EQUAL`）。
pub const SHADOW_BINDING_CMP_SAMPLER: u32 = 2;
pub const SHADOW_BINDING_MARK0: u32 = 5;
pub const SHADOW_BINDING_CMD0: u32 = 6;
/// MASK 行命令环（b10..b12，仅覆盖 c0..c2）。
pub const SHADOW_BINDING_MASK_CMD0: u32 = 10;
/// 压缩计数（b13）：12×u32，单面不透明 c0..3 + 双面不透明 c0..3 + MASK c0..2 + 预留。
pub const SHADOW_BINDING_COUNTS: u32 = 13;
/// 双面不透明命令环（b14..b17，覆盖全 4 级 c0..c3，绑定无背面剔除深度管线）。
pub const SHADOW_BINDING_DOUBLE_SIDED_CMD0: u32 = 14;

const _: () = assert!(
    SHADOW_CASCADES == 4 && MAX_MASK_CASCADES == 3 && SHADOW_ARRAY_LAYERS == 5,
    "SHADOW_SET_DESC 固定 5 层深度数组 + 4 级单面不透明 + 4 级双面不透明 + 3 级 MASK"
);
const CS: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;
const FS: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;

/// shadow 集：b0 UBO / b1 5 层深度数组 / b2 硬件比较采样器 / b5 DEVICE_LOCAL 标记 /
/// b6..b9 单面不透明命令环 / b10..b12 MASK 命令环 / b13 压缩计数 / b14..b17 双面不透明命令环。
pub(crate) static SHADOW_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "shadow",
    &[
        BindingDesc::new(
            SHADOW_BINDING_UNIFORM,
            DescKind::UniformBuffer,
            stages(&[vk::ShaderStageFlags::VERTEX, FS, CS]),
        ),
        BindingDesc::new(
            SHADOW_BINDING_MAP_ARRAY,
            DescKind::SampledImage,
            stages(&[FS, CS]),
        ),
        BindingDesc::new(
            SHADOW_BINDING_CMP_SAMPLER,
            DescKind::Sampler,
            stages(&[FS, CS]),
        ),
        BindingDesc::new(SHADOW_BINDING_MARK0, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0 + 1, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0 + 2, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0 + 3, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_MASK_CMD0, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_MASK_CMD0 + 1, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_MASK_CMD0 + 2, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_COUNTS, DescKind::StorageBuffer, CS),
        BindingDesc::new(
            SHADOW_BINDING_DOUBLE_SIDED_CMD0,
            DescKind::StorageBuffer,
            CS,
        ),
        BindingDesc::new(
            SHADOW_BINDING_DOUBLE_SIDED_CMD0 + 1,
            DescKind::StorageBuffer,
            CS,
        ),
        BindingDesc::new(
            SHADOW_BINDING_DOUBLE_SIDED_CMD0 + 2,
            DescKind::StorageBuffer,
            CS,
        ),
        BindingDesc::new(
            SHADOW_BINDING_DOUBLE_SIDED_CMD0 + 3,
            DescKind::StorageBuffer,
            CS,
        ),
    ],
);

/// shadow 资源族（5 层深度数组 + 缓冲族 + 屏幕遮罩目标族 + 描述符集）。
pub struct ShadowTargets {
    device: Device,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    depth_array: ShadowDepthArray,
    mask_targets: ShadowMaskTargets,
    buffers: ShadowBuffers,
    compact: bool,
    /// 各深度数组层是否已完成首次布局迁移（进入 `SHADER_READ_ONLY_OPTIMAL`）。
    initialized: [bool; SHADOW_ARRAY_LAYERS],
    /// 当前可读 c0 层号（0 或 1），仅当 c0 实际重绘时 ping-pong 翻转，防静态帧读错层与跨帧 WAR。
    active_c0_layer: u32,
}

impl ShadowTargets {
    /// 创建 5 层深度数组、缓冲族、屏幕遮罩目标族与帧槽描述符集。
    pub fn new(ctx: &Context, screen_extent: vk::Extent2D) -> Result<Self> {
        let initial_map_size = ShadowQualityPreset::for_tier(ShadowQuality::default()).map_size;
        let depth_array = ShadowDepthArray::new(ctx, initial_map_size)?;
        let mask_targets = ShadowMaskTargets::new(ctx, screen_extent)?;
        let buffers = ShadowBuffers::new(ctx)?;
        let mut this = Self {
            device: ctx.device.clone(),
            set_layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            sets: Vec::new(),
            depth_array,
            mask_targets,
            buffers,
            compact: ctx.draw_indirect_count_supported(),
            initialized: [false; SHADOW_ARRAY_LAYERS],
            // 初值 1，首次绘制 c0 翻转至层 0
            active_c0_layer: 1,
        };
        this.build_descriptors(ctx)?;
        info!(
            "shadow 资源就绪: 5 层 {:?} 深度数组 {}²（{:.1} MiB，layer 0/1 双缓冲 c0 + layer 2..4 持久 c1..c3）\
             + 全屏 R8_UNORM ShadowMask {}×{} × {} 帧槽（UBO {SHADOW_UBO_SIZE}B / drawIndirectCount={} / 计数 {SHADOW_COUNTS_SIZE}B）",
            this.depth_array.format(),
            this.depth_array.map_size(),
            this.depth_array.vram_bytes() as f64 / (1024.0 * 1024.0),
            this.mask_targets.extent().width,
            this.mask_targets.extent().height,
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
        self.write_all_sets(device)
    }

    fn write_all_sets(&self, device: &Device) -> Result<()> {
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            let mut writer = DescriptorWriter::new(&SHADOW_SET_DESC, self.sets[slot]);
            writer.buffer(
                SHADOW_BINDING_UNIFORM,
                self.buffers.ubos.raw(slot),
                0,
                vk::WHOLE_SIZE,
            );
            writer.image(
                SHADOW_BINDING_MAP_ARRAY,
                self.depth_array.array_view(),
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            );
            writer.sampler(SHADOW_BINDING_CMP_SAMPLER, self.depth_array.cmp_sampler());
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
                writer.buffer(
                    SHADOW_BINDING_DOUBLE_SIDED_CMD0 + c as u32,
                    self.buffers.double_sided_commands[c].raw(slot),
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

    /// 质量档位切换导致深度图分辨率变化时重建 5 层深度数组并重绑描述符；返回是否发生重建。
    pub fn ensure_map_size(&mut self, ctx: &Context, map_size: u32) -> Result<bool> {
        let size = map_size.max(64);
        if self.depth_array.map_size() == size {
            return Ok(false);
        }
        unsafe { ctx.device.device_wait_idle() }?;
        let rebuilt = ShadowDepthArray::new(ctx, size)?;
        self.depth_array = rebuilt;
        self.initialized = [false; SHADOW_ARRAY_LAYERS];
        self.active_c0_layer = 1;
        self.write_all_sets(&ctx.device)?;
        info!(
            "shadow 深度数组热切至 {}² {:?}（{:.1} MiB）",
            self.depth_array.map_size(),
            self.depth_array.format(),
            self.depth_array.vram_bytes() as f64 / (1024.0 * 1024.0),
        );
        Ok(true)
    }

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下幂等重建屏幕阴影遮罩目标族。
    pub fn ensure_screen_extent_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.mask_targets.ensure_idle(ctx, extent)
    }

    /// 窗口尺寸变化时幂等重建屏幕阴影遮罩目标族。
    pub fn ensure_screen_extent(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.mask_targets.ensure(ctx, extent)
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        SetLayout::new(&SHADOW_SET_DESC, self.set_layout)
    }

    #[must_use]
    pub fn mask_set_layout(&self) -> SetLayout {
        self.mask_targets.set_layout()
    }

    #[must_use]
    pub fn frame_set(&self, slot: usize) -> DescSet {
        DescSet::new(&SHADOW_SET_DESC, self.sets[slot])
    }

    #[must_use]
    pub fn mask_targets(&self) -> &ShadowMaskTargets {
        &self.mask_targets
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
    pub fn double_sided_command(&self, slot: usize, cascade: usize) -> BufferHandle {
        self.buffers.double_sided_command(slot, cascade)
    }

    #[must_use]
    pub fn mask_command(&self, slot: usize, cascade: usize) -> BufferHandle {
        self.buffers.mask_command(slot, cascade)
    }

    #[must_use]
    pub fn depth_array_image(&self) -> vk::Image {
        self.depth_array.image()
    }

    #[must_use]
    pub fn depth_format(&self) -> vk::Format {
        self.depth_array.format()
    }

    #[must_use]
    pub fn depth_format_label(&self) -> &'static str {
        match self.depth_array.format() {
            vk::Format::D16_UNORM => "D16_UNORM",
            vk::Format::D32_SFLOAT => "D32_SFLOAT",
            _ => "UNKNOWN",
        }
    }

    #[must_use]
    pub fn depth_vram_bytes(&self) -> u64 {
        self.depth_array.vram_bytes()
    }

    #[must_use]
    pub fn map_size(&self) -> u32 {
        self.depth_array.map_size()
    }

    /// 按本帧 `c0_dirty` 决定是否翻转双缓冲 c0 层号，并返回本帧应写/应读的 c0 层（0 或 1）。
    pub fn advance_c0_layer(&mut self, c0_dirty: bool) -> u32 {
        if c0_dirty {
            self.active_c0_layer ^= 1;
        }
        self.active_c0_layer
    }

    /// 取四个级联本帧对应的单层深度附件视图（c0 走 `c0_layer`，c1..c3 走 layer 2..4）。
    #[must_use]
    pub fn cascade_views(&self, c0_layer: u32) -> [vk::ImageView; SHADOW_CASCADES] {
        [
            self.depth_array.layer_view(c0_layer as usize),
            self.depth_array.layer_view(2),
            self.depth_array.layer_view(3),
            self.depth_array.layer_view(4),
        ]
    }

    /// 取出 5 层中尚需首次布局迁移的层掩码（bit 0..4），并标记为已初始化。
    pub fn take_uninitialized_mask(&mut self) -> u8 {
        let mut mask = 0u8;
        for (layer, init) in self.initialized.iter_mut().enumerate() {
            if !*init {
                mask |= 1u8 << layer;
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
