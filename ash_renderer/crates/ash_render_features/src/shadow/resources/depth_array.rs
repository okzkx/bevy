//! 单张 5 层阴影深度数组与硬件比较采样器：
//! - layer 0 / 1：双缓冲 c0（消除近级联跨帧 WAR 停顿）；
//! - layer 2 / 3 / 4：持久缓存 c1 / c2 / c3（支持跨帧静态跳过与错帧刷新）；
//! - 全档统一采用 `D32_SFLOAT`（消除 200～320 m 大世界级联斜照平地深度量化阶梯，并避免切档变更附件格式）；
//! - 硬件 `sampler_comparison`（`CompareOp::GREATER_OR_EQUAL` + `LINEAR`），单 tap 完成 2×2 硬件 PCF。

use ash::{vk, Device};

use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::device::buffer::create_bound_image_memory;
use ash_render_core::core::device::context::Context;

/// 深度数组总层数：2 层双缓冲 c0 + 3 层持久缓存 c1..c3。
pub const SHADOW_ARRAY_LAYERS: usize = 5;

/// 选定阴影深度图格式：大世界高精度级联统一使用 `D32_SFLOAT`，消除 16 位量化阶梯与切档格式失配。
#[must_use]
pub fn preferred_shadow_depth_format(_ctx: &Context) -> vk::Format {
    vk::Format::D32_SFLOAT
}

/// 5 层阴影深度数组 + 1 个 `2D_ARRAY` 采样视图 + 5 个单层 `2D` 渲染附件视图 + 硬件比较采样器。
pub struct ShadowDepthArray {
    device: Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
    array_view: vk::ImageView,
    layer_views: [vk::ImageView; SHADOW_ARRAY_LAYERS],
    cmp_sampler: vk::Sampler,
    format: vk::Format,
    map_size: u32,
}

impl ShadowDepthArray {
    pub fn new(ctx: &Context, map_size: u32) -> Result<Self> {
        let device = &ctx.device;
        let format = preferred_shadow_depth_format(ctx);
        let size = map_size.max(64);
        let image = unsafe {
            device.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(format)
                    .extent(vk::Extent3D {
                        width: size,
                        height: size,
                        depth: 1,
                    })
                    .mip_levels(1)
                    .array_layers(SHADOW_ARRAY_LAYERS as u32)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(
                        vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
                            | vk::ImageUsageFlags::SAMPLED,
                    )
                    .sharing_mode(vk::SharingMode::EXCLUSIVE)
                    .initial_layout(vk::ImageLayout::UNDEFINED),
                None,
            )
        }
        .map_err(|e| VulkanError::Init(format!("shadow 5 层深度数组创建失败: {e}")))?;

        let bound = create_bound_image_memory(device, ctx.memory_contract(), image)
            .inspect_err(|_| unsafe { device.destroy_image(image, None) })?;

        let mut this = Self {
            device: device.clone(),
            image,
            memory: bound.memory,
            array_view: vk::ImageView::null(),
            layer_views: [vk::ImageView::null(); SHADOW_ARRAY_LAYERS],
            cmp_sampler: vk::Sampler::null(),
            format,
            map_size: size,
        };

        this.array_view = unsafe {
            device.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D_ARRAY)
                    .format(format)
                    .subresource_range(
                        vk::ImageSubresourceRange::default()
                            .aspect_mask(vk::ImageAspectFlags::DEPTH)
                            .base_mip_level(0)
                            .level_count(1)
                            .base_array_layer(0)
                            .layer_count(SHADOW_ARRAY_LAYERS as u32),
                    ),
                None,
            )
        }?;

        for (layer, view_slot) in this.layer_views.iter_mut().enumerate() {
            *view_slot = unsafe {
                device.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(format)
                        .subresource_range(
                            vk::ImageSubresourceRange::default()
                                .aspect_mask(vk::ImageAspectFlags::DEPTH)
                                .base_mip_level(0)
                                .level_count(1)
                                .base_array_layer(layer as u32)
                                .layer_count(1),
                        ),
                    None,
                )
            }?;
        }

        let filter = if ctx.depth_linear_filter_supported(format) {
            vk::Filter::LINEAR
        } else {
            vk::Filter::NEAREST
        };
        this.cmp_sampler = unsafe {
            device.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(filter)
                    .min_filter(filter)
                    .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .compare_enable(true)
                    .compare_op(vk::CompareOp::GREATER_OR_EQUAL)
                    .anisotropy_enable(false)
                    .min_lod(0.0)
                    .max_lod(0.0),
                None,
            )
        }?;
        ctx.name_object(this.image, "shadow_depth_array");
        ctx.name_object(this.cmp_sampler, "shadow_cmp_sampler");
        Ok(this)
    }

    #[must_use]
    pub fn image(&self) -> vk::Image {
        self.image
    }

    #[must_use]
    pub fn array_view(&self) -> vk::ImageView {
        self.array_view
    }

    #[must_use]
    pub fn layer_view(&self, layer: usize) -> vk::ImageView {
        self.layer_views[layer]
    }

    #[must_use]
    pub fn cmp_sampler(&self) -> vk::Sampler {
        self.cmp_sampler
    }

    #[must_use]
    pub fn format(&self) -> vk::Format {
        self.format
    }

    #[must_use]
    pub fn map_size(&self) -> u32 {
        self.map_size
    }

    /// 深度数组显存估算（字节，供诊断面板与统计报表显示）。
    #[must_use]
    pub fn vram_bytes(&self) -> u64 {
        let bpp = match self.format {
            vk::Format::D16_UNORM => 2u64,
            _ => 4u64,
        };
        u64::from(self.map_size) * u64::from(self.map_size) * (SHADOW_ARRAY_LAYERS as u64) * bpp
    }
}

impl Drop for ShadowDepthArray {
    fn drop(&mut self) {
        unsafe {
            if self.cmp_sampler != vk::Sampler::null() {
                self.device.destroy_sampler(self.cmp_sampler, None);
            }
            for &view in &self.layer_views {
                if view != vk::ImageView::null() {
                    self.device.destroy_image_view(view, None);
                }
            }
            if self.array_view != vk::ImageView::null() {
                self.device.destroy_image_view(self.array_view, None);
            }
            self.device.destroy_image(self.image, None);
            self.device.free_memory(self.memory, None);
        }
    }
}
