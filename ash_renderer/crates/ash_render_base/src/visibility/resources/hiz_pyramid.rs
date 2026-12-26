//! Hi-Z 深度金字塔目标与描述符：R32_SFLOAT ×2 帧槽，每帧由 compute 归约链重写。
//!
//! 生命周期：
//! - `initialized[slot]` 不再在 `record_reduction` 录制期间用 `AtomicBool` 偷改，而是在
//!   `queue_submit` 成功后经 [`HizPyramid::note_submitted`] 统一发布（同时递减 `warmup`），
//!   提交失败或提前让路不会污染布局状态。
//! - 布局屏障全部复用 `render/core` 的 [`ImageBarrier::with_range`]，不再手写底层 `cmd_pipeline_barrier`。

use ash::{vk, Device};
use bevy::log::{debug, info};

use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::asset::image_spec::full_mip_chain;
use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
use ash_render_core::core::binding::set_layout::{
    BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use ash_render_core::core::device::barrier::ImageBarrier;
use ash_render_core::core::device::buffer::create_bound_image_memory;
use ash_render_core::core::device::one_shot_readback::OneShotReadback;
use ash_render_core::{core::device::context::Context, core::device::context::MAX_FRAMES_IN_FLIGHT};

const CS: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;

/// 归约一级：b0 上一级（采样）/ b1 本级（存储写）。
pub(crate) static HIZ_REDUCE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "hiz_reduce",
    &[
        BindingDesc::new(0, DescKind::SampledImage, CS),
        BindingDesc::new(1, DescKind::StorageImage, CS),
    ],
);

/// 遮挡测试读整条金字塔：b0 全 mip 采样视图。
pub(crate) static HIZ_OCCLUSION_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "hiz_occlusion",
    &[BindingDesc::new(0, DescKind::SampledImage, CS)],
);

/// 金字塔格式：深度值域 `[0,1]` 直存。能力不足在 [`HizPyramid::new`] 报错退出，不静默换格式。
const HIZ_FORMAT: vk::Format = vk::Format::R32_SFLOAT;

pub use super::hiz_math::{half_res_extent, occluded_reverse_z, occlusion_mip_level};

/// 一帧槽的金字塔 image + dedicated memory（DEVICE_LOCAL）。
struct HizImage {
    device: Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
}

impl Drop for HizImage {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_image(self.image, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

/// 单帧槽的全部视图。
struct HizViews {
    device: Device,
    /// 遮挡测试的全链采样视图（GENERAL 布局，textureLoad 按层取）。
    occlusion: vk::ImageView,
    /// 归约目标 storage 视图（每级一张）。
    storage: Vec<vk::ImageView>,
    /// 归约源采样视图（每级一张）。
    src: Vec<vk::ImageView>,
}

impl Drop for HizViews {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_image_view(self.occlusion, None);
            for view in self.storage.drain(..).chain(self.src.drain(..)) {
                self.device.destroy_image_view(view, None);
            }
        }
    }
}

/// 归约描述符集合（layout + 预留至设备最大 mip 链的 pool，跨 rebuild 复用）。
struct ReductionDescriptors {
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    pool_levels: u32,
    /// set 下标 = `slot * levels + level`。
    sets: Vec<vk::DescriptorSet>,
}

/// 一次读回的统计行（只进计量/验证，不进绘制路径）。
#[derive(Debug)]
pub struct HizCensus {
    pub level: u32,
    pub width: u32,
    pub height: u32,
    pub min: f32,
    pub max: f32,
    pub mean: f32,
    /// 恰为 0 的像素占比（背景/远平面 clear 值——占比异常 = 归约链路故障信号）。
    pub zero_ratio: f32,
}

/// Hi-Z 深度金字塔：×2 帧槽 image + 全部视图 + 归约/遮挡两套描述符集与提交态记账。
pub struct HizPyramid {
    device: Device,
    slots: Vec<HizImage>,
    views: Vec<HizViews>,
    /// 每帧槽金字塔是否已有合法已提交内容（仅由 [`Self::note_submitted`] 置位）。
    initialized: [bool; MAX_FRAMES_IN_FLIGHT],
    /// 重建后的预热计数（>0 = 内容未就绪，遮挡测试跳过；每次提交后递减）。
    warmup: u32,
    levels: u32,
    screen_extent: vk::Extent2D,
    extent: vk::Extent2D,
    reduction: ReductionDescriptors,
    occlusion_layout: vk::DescriptorSetLayout,
    occlusion_pool: vk::DescriptorPool,
    occlusion_sets: Vec<vk::DescriptorSet>,
}

impl HizPyramid {
    /// 建金字塔：查格式能力 → ×2 帧槽 image → 全部视图 → 归约与遮挡两套描述符集。
    ///
    /// # Errors
    /// 格式能力不足，或 Vulkan 创建/分配/绑定失败。
    pub fn new(ctx: &Context, extent: vk::Extent2D, depth_images: &[vk::Image]) -> Result<Self> {
        let features = unsafe {
            ctx.instance
                .get_physical_device_format_properties(ctx.physical_device, HIZ_FORMAT)
        }
        .optimal_tiling_features;
        let required = vk::FormatFeatureFlags::STORAGE_IMAGE
            | vk::FormatFeatureFlags::SAMPLED_IMAGE
            | vk::FormatFeatureFlags::TRANSFER_SRC;
        if !features.contains(required) {
            return Err(VulkanError::Init(format!(
                "Hi-Z 格式 {HIZ_FORMAT:?} 的 optimal tiling features {features:?} 不含所需 {required:?}，金字塔无法按该使用角色建立"
            )));
        }
        let base_extent = half_res_extent(extent);
        let levels = full_mip_chain(base_extent.width, base_extent.height);
        info!(
            "Hi-Z 格式能力实测: {HIZ_FORMAT:?} optimal features 含 STORAGE_IMAGE | SAMPLED_IMAGE | TRANSFER_SRC（半分辨率 {}x{} 起建，{levels} 级）",
            base_extent.width, base_extent.height,
        );
        let mut this = Self {
            device: ctx.device.clone(),
            slots: Vec::new(),
            views: Vec::new(),
            initialized: [false; MAX_FRAMES_IN_FLIGHT],
            warmup: MAX_FRAMES_IN_FLIGHT as u32,
            levels,
            screen_extent: extent,
            extent: base_extent,
            reduction: ReductionDescriptors {
                set_layout: vk::DescriptorSetLayout::null(),
                pool: vk::DescriptorPool::null(),
                pool_levels: 0,
                sets: Vec::new(),
            },
            occlusion_layout: vk::DescriptorSetLayout::null(),
            occlusion_pool: vk::DescriptorPool::null(),
            occlusion_sets: Vec::new(),
        };
        this.build_images_and_views(ctx, depth_images)?;
        this.build_reduction_pool(ctx)?;
        this.write_reduction_sets(ctx)?;
        this.build_occlusion_sets(ctx)?;
        info!(
            "Hi-Z 金字塔就绪: {HIZ_FORMAT:?} 半分辨率 {}x{}（屏幕 {}x{}）×{levels} 级 ×{MAX} 帧槽（重建 warmup {MAX} 帧）",
            base_extent.width,
            base_extent.height,
            extent.width,
            extent.height,
            MAX = MAX_FRAMES_IN_FLIGHT,
        );
        Ok(this)
    }

    #[must_use]
    pub fn levels(&self) -> u32 {
        self.levels
    }

    /// 对应的全分辨率屏幕尺寸（`occlusion_probe` 投屏参照口径）。
    pub fn screen_extent(&self) -> vk::Extent2D {
        self.screen_extent
    }

    /// 金字塔内容是否就绪（重建后两个帧槽都已成功提交归约）。
    #[must_use]
    pub fn ready(&self) -> bool {
        self.warmup == 0
    }

    #[must_use]
    pub fn is_slot_initialized(&self, slot: usize) -> bool {
        self.initialized[slot % self.initialized.len()]
    }

    #[must_use]
    pub fn image(&self, slot: usize) -> vk::Image {
        self.slots[slot % self.slots.len()].image
    }

    #[must_use]
    pub fn reduce_set(&self, slot: usize, level: u32) -> DescSet {
        let slot = slot % self.slots.len();
        let set = self.reduction.sets[slot * self.levels as usize + level as usize];
        DescSet::new(&HIZ_REDUCE_SET_DESC, set)
    }

    #[must_use]
    pub fn reduce_layout(&self) -> SetLayout {
        SetLayout::new(&HIZ_REDUCE_SET_DESC, self.reduction.set_layout)
    }

    #[must_use]
    pub fn occlusion_set(&self, slot: usize) -> DescSet {
        let idx = slot % self.occlusion_sets.len();
        DescSet::new(&HIZ_OCCLUSION_SET_DESC, self.occlusion_sets[idx])
    }

    #[must_use]
    pub fn occlusion_layout(&self) -> SetLayout {
        SetLayout::new(&HIZ_OCCLUSION_SET_DESC, self.occlusion_layout)
    }

    /// 帧提交成功后发布本槽金字塔已初始化状态并递减预热计数。
    pub fn note_submitted(&mut self, slot: usize) {
        let idx = slot % self.initialized.len();
        self.initialized[idx] = true;
        self.warmup = self.warmup.saturating_sub(1);
    }

    /// 第 `level` 级的尺寸（逐级减半取整，下限 1）。
    #[must_use]
    pub fn level_dims(&self, level: u32) -> (u32, u32) {
        (
            (self.extent.width >> level).max(1),
            (self.extent.height >> level).max(1),
        )
    }

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下重建 Hi-Z 金字塔（`screen_extent` 没变跳过）。
    ///
    /// # Errors
    /// 新资源创建失败。
    pub fn rebuild_idle(
        &mut self,
        ctx: &Context,
        extent: vk::Extent2D,
        depth_images: &[vk::Image],
    ) -> Result<()> {
        if self.screen_extent == extent {
            return Ok(());
        }
        // 先清尺寸态与初始化账，避免重建中途失败留下旧尺寸假阳性
        self.screen_extent = vk::Extent2D::default();
        self.initialized = [false; MAX_FRAMES_IN_FLIGHT];
        self.warmup = MAX_FRAMES_IN_FLIGHT as u32;
        self.drop_resources();
        let base_extent = half_res_extent(extent);
        self.extent = base_extent;
        self.levels = full_mip_chain(base_extent.width, base_extent.height);
        self.build_images_and_views(ctx, depth_images)?;
        self.write_reduction_sets(ctx)?;
        self.build_occlusion_sets(ctx)?;
        self.screen_extent = extent;
        debug!(
            "Hi-Z 金字塔随 swapchain 重建: 半分辨率 {}x{}（屏幕 {}x{}）×{} 级（{} 帧槽，warmup 重置）",
            base_extent.width,
            base_extent.height,
            extent.width,
            extent.height,
            self.levels,
            MAX_FRAMES_IN_FLIGHT,
        );
        Ok(())
    }

    /// 读回指定级全量（原始 f32 行主序）。布局 `GENERAL → TRANSFER_SRC_OPTIMAL → GENERAL`。
    ///
    /// # Errors
    /// 槽位或级号越界、该帧槽尚未完成首帧归约初始化，或 staging/命令提交/映射失败。
    pub fn readback_level_raw(
        &self,
        ctx: &Context,
        slot: usize,
        level: u32,
    ) -> Result<(u32, u32, Vec<f32>)> {
        use vk::{AccessFlags as A, ImageLayout as L, PipelineStageFlags as S};
        if slot >= self.slots.len() {
            return Err(VulkanError::Capacity(format!(
                "Hi-Z 读回槽位 {slot} 越界（共 {} 槽）",
                self.slots.len()
            )));
        }
        if level >= self.levels {
            return Err(VulkanError::Capacity(format!(
                "Hi-Z 读回级号 {level} 越界（共 {} 级）",
                self.levels
            )));
        }
        if !self.initialized[slot] {
            return Err(VulkanError::Contract(format!(
                "Hi-Z 槽位 {slot} 尚未初始化（仍处 UNDEFINED 布局），禁止按 GENERAL 读回"
            )));
        }
        let (w, h) = self.level_dims(level);
        let image = self.slots[slot].image;
        let byte_size = u64::from(w) * u64::from(h) * 4;
        let region = vk::BufferImageCopy::default()
            .buffer_offset(0)
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .mip_level(level)
                    .layer_count(1),
            )
            .image_extent(vk::Extent3D {
                width: w,
                height: h,
                depth: 1,
            });
        let mut bytes = vec![0u8; byte_size as usize];
        unsafe {
            let readback = OneShotReadback::begin(ctx, byte_size)?;
            ImageBarrier::transition(
                image,
                vk::ImageAspectFlags::COLOR,
                (L::GENERAL, L::TRANSFER_SRC_OPTIMAL),
                (S::ALL_COMMANDS, S::TRANSFER),
                (A::MEMORY_WRITE, A::TRANSFER_READ),
            )
            .with_range(level, 1, 0, 1)
            .record(&ctx.device, readback.cb);
            ctx.device.cmd_copy_image_to_buffer(
                readback.cb,
                image,
                L::TRANSFER_SRC_OPTIMAL,
                readback.staging,
                &[region],
            );
            ImageBarrier::transition(
                image,
                vk::ImageAspectFlags::COLOR,
                (L::TRANSFER_SRC_OPTIMAL, L::GENERAL),
                (S::TRANSFER, S::COMPUTE_SHADER),
                (A::TRANSFER_READ, A::SHADER_READ | A::SHADER_WRITE),
            )
            .with_range(level, 1, 0, 1)
            .record(&ctx.device, readback.cb);
            readback.finish_and_read(ctx, &mut bytes)?;
        }
        let floats = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_ne_bytes(*c))
            .collect();
        Ok((w, h, floats))
    }

    /// 读回指定级并出统计（语义见 [`HizCensus`]）。
    ///
    /// # Errors
    /// 同 [`Self::readback_level_raw`]。
    pub fn readback_level(&self, ctx: &Context, slot: usize, level: u32) -> Result<HizCensus> {
        let (w, h, floats) = self.readback_level_raw(ctx, slot, level)?;
        let mut min = f32::INFINITY;
        let mut max = f32::NEG_INFINITY;
        let mut sum = 0.0f64;
        let mut zeros = 0u64;
        for &v in &floats {
            min = min.min(v);
            max = max.max(v);
            sum += f64::from(v);
            if v == 0.0 {
                zeros += 1;
            }
        }
        Ok(HizCensus {
            level,
            width: w,
            height: h,
            min,
            max,
            mean: (sum / floats.len() as f64) as f32,
            zero_ratio: zeros as f32 / floats.len() as f32,
        })
    }

    fn build_images_and_views(&mut self, ctx: &Context, depth_images: &[vk::Image]) -> Result<()> {
        let device = &ctx.device;
        let mut slots = Vec::new();
        for _ in 0..MAX_FRAMES_IN_FLIGHT {
            let image = unsafe {
                device.create_image(
                    &vk::ImageCreateInfo::default()
                        .image_type(vk::ImageType::TYPE_2D)
                        .format(HIZ_FORMAT)
                        .extent(vk::Extent3D {
                            width: self.extent.width,
                            height: self.extent.height,
                            depth: 1,
                        })
                        .mip_levels(self.levels)
                        .array_layers(1)
                        .samples(vk::SampleCountFlags::TYPE_1)
                        .tiling(vk::ImageTiling::OPTIMAL)
                        .usage(
                            vk::ImageUsageFlags::STORAGE
                                | vk::ImageUsageFlags::SAMPLED
                                | vk::ImageUsageFlags::TRANSFER_SRC,
                        )
                        .sharing_mode(vk::SharingMode::EXCLUSIVE)
                        .initial_layout(vk::ImageLayout::UNDEFINED),
                    None,
                )
            }?;
            let bound = create_bound_image_memory(device, ctx.memory_contract(), image)
                .inspect_err(|_| unsafe { device.destroy_image(image, None) })?;
            slots.push(HizImage {
                device: device.clone(),
                image,
                memory: bound.memory,
            });
        }
        self.slots = slots;
        let mut views = Vec::with_capacity(self.slots.len());
        for (slot, hiz_image) in self.slots.iter().enumerate() {
            let image = hiz_image.image;
            let mut current = HizViews {
                device: device.clone(),
                occlusion: unsafe {
                    create_view(device, image, HIZ_FORMAT, color_range(0, self.levels))
                }?,
                storage: Vec::with_capacity(self.levels as usize),
                src: Vec::with_capacity(self.levels as usize),
            };
            for level in 0..self.levels {
                current.storage.push(unsafe {
                    create_view(device, image, HIZ_FORMAT, color_range(level, 1))
                }?);
                // level 0 的源 = 全分辨率深度附件（D32，DEPTH aspect）；L≥1 的源 = 金字塔 L-1 级。
                let source = if level == 0 {
                    let depth = vk::ImageSubresourceRange::default()
                        .aspect_mask(vk::ImageAspectFlags::DEPTH)
                        .level_count(1)
                        .layer_count(1);
                    unsafe {
                        create_view(
                            device,
                            depth_images[slot],
                            ash_render_core::core::target::depth::DEPTH_FORMAT,
                            depth,
                        )
                    }
                } else {
                    unsafe { create_view(device, image, HIZ_FORMAT, color_range(level - 1, 1)) }
                };
                current.src.push(source?);
            }
            views.push(current);
        }
        self.views = views;
        Ok(())
    }

    fn build_reduction_pool(&mut self, ctx: &Context) -> Result<()> {
        let device = &ctx.device;
        self.reduction.set_layout = HIZ_REDUCE_SET_DESC.create(device)?;
        let max_dim = ctx.limits().max_image_dimension2_d;
        self.reduction.pool_levels = full_mip_chain(max_dim, max_dim);
        self.reduction.pool = create_pool(
            device,
            &HIZ_REDUCE_SET_DESC,
            MAX_FRAMES_IN_FLIGHT as u32 * self.reduction.pool_levels,
        )?;
        Ok(())
    }

    fn write_reduction_sets(&mut self, ctx: &Context) -> Result<()> {
        let device = &ctx.device;
        if self.levels > self.reduction.pool_levels {
            return Err(VulkanError::Init(format!(
                "Hi-Z {} 级超出描述符 pool 预留的 {} 级（extent 超过设备 maxImageDimension2D）",
                self.levels, self.reduction.pool_levels
            )));
        }
        self.reduction.sets.clear();
        let sets = realloc_sets(
            device,
            self.reduction.pool,
            self.reduction.set_layout,
            MAX_FRAMES_IN_FLIGHT * self.levels as usize,
        )?;
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            for level in 0..self.levels as usize {
                let set = sets[slot * self.levels as usize + level];
                let mut writer = DescriptorWriter::new(&HIZ_REDUCE_SET_DESC, set);
                writer
                    .image(
                        0,
                        self.views[slot].src[level],
                        if level == 0 {
                            vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL
                        } else {
                            vk::ImageLayout::GENERAL
                        },
                    )
                    .image(1, self.views[slot].storage[level], vk::ImageLayout::GENERAL);
                writer.submit(device)?;
            }
        }
        self.reduction.sets = sets;
        Ok(())
    }

    fn build_occlusion_sets(&mut self, ctx: &Context) -> Result<()> {
        let device = &ctx.device;
        if self.occlusion_pool == vk::DescriptorPool::null() {
            self.occlusion_layout = HIZ_OCCLUSION_SET_DESC.create(device)?;
            self.occlusion_pool =
                create_pool(device, &HIZ_OCCLUSION_SET_DESC, MAX_FRAMES_IN_FLIGHT as u32)?;
        }
        self.occlusion_sets = realloc_sets(
            device,
            self.occlusion_pool,
            self.occlusion_layout,
            MAX_FRAMES_IN_FLIGHT,
        )?;
        for (set, views) in self.occlusion_sets.iter().zip(&self.views) {
            let mut writer = DescriptorWriter::new(&HIZ_OCCLUSION_SET_DESC, *set);
            writer.image(0, views.occlusion, vk::ImageLayout::GENERAL);
            writer.submit(device)?;
        }
        Ok(())
    }

    fn drop_resources(&mut self) {
        self.views.clear();
        self.slots.clear();
    }
}

impl Drop for HizPyramid {
    fn drop(&mut self) {
        self.drop_resources();
        unsafe {
            self.device
                .destroy_descriptor_set_layout(self.reduction.set_layout, None);
            self.device
                .destroy_descriptor_pool(self.reduction.pool, None);
            self.device
                .destroy_descriptor_pool(self.occlusion_pool, None);
            self.device
                .destroy_descriptor_set_layout(self.occlusion_layout, None);
        }
    }
}

fn color_range(first_level: u32, level_count: u32) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .base_mip_level(first_level)
        .level_count(level_count)
        .layer_count(1)
}

fn create_pool(device: &Device, desc: &SetLayoutDesc, max_sets: u32) -> Result<vk::DescriptorPool> {
    let pool_sizes = desc.pool_sizes_vec(max_sets);
    let info = vk::DescriptorPoolCreateInfo::default()
        .max_sets(max_sets)
        .pool_sizes(&pool_sizes);
    Ok(unsafe { device.create_descriptor_pool(&info, None) }?)
}

fn realloc_sets(
    device: &Device,
    pool: vk::DescriptorPool,
    layout: vk::DescriptorSetLayout,
    count: usize,
) -> Result<Vec<vk::DescriptorSet>> {
    let layouts = vec![layout; count];
    let info = vk::DescriptorSetAllocateInfo::default()
        .descriptor_pool(pool)
        .set_layouts(&layouts);
    unsafe {
        device.reset_descriptor_pool(pool, vk::DescriptorPoolResetFlags::empty())?;
        Ok(device.allocate_descriptor_sets(&info)?)
    }
}

/// 创建 `image` 的 2D 视图。
///
/// # Safety
/// `image` 须为合法句柄且寿命覆盖返回视图的使用期。
unsafe fn create_view(
    device: &Device,
    image: vk::Image,
    format: vk::Format,
    range: vk::ImageSubresourceRange,
) -> Result<vk::ImageView> {
    let info = vk::ImageViewCreateInfo::default()
        .image(image)
        .view_type(vk::ImageViewType::TYPE_2D)
        .format(format)
        .subresource_range(range);
    Ok(unsafe { device.create_image_view(&info, None) }?)
}
