//! 贴图资源本体：按 [`ImageSpec`] 建 `VkImage` + dedicated memory + 全量 view。
//! 驻留缓存与延迟销毁见 [`super::image_cache::ImageCache`]。

use ash::{vk, Device, Instance};
use bevy::log::debug;

use crate::common::error::{Result, VulkanError};
use crate::render::core::asset::image_spec::ImageSpec;
use crate::render::core::device::buffer::{create_bound_image_memory, MemoryContract};
use crate::render::core::device::transfer::is_block_compressed;

/// 一张 2D 贴图：VkImage（OPTIMAL，UNDEFINED 起步）+ dedicated memory + 全量 view。
pub struct GpuImage {
    device: Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    width: u32,
    height: u32,
    format: vk::Format,
    mip_levels: u32,
    alloc_bytes: u64,
}

impl GpuImage {
    /// 建 image → 查 requirements → 选 DEVICE_LOCAL 类型 → 恰量分配 → 绑定 → 建 view。
    /// 任一步失败回收已建对象。
    ///
    /// # Errors
    /// 格式的 optimal tiling feature 不足，或 Vulkan 创建/分配/绑定失败。
    pub fn create(
        device: &Device,
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        contract: &MemoryContract,
        spec: &ImageSpec,
        sharing_families: &[u32],
    ) -> Result<Self> {
        let usage = vk::ImageUsageFlags::TRANSFER_DST
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::SAMPLED;
        let required_features = vk::FormatFeatureFlags::TRANSFER_DST
            | vk::FormatFeatureFlags::TRANSFER_SRC
            | vk::FormatFeatureFlags::SAMPLED_IMAGE;
        let features =
            unsafe { instance.get_physical_device_format_properties(physical_device, spec.format) }
                .optimal_tiling_features;
        if !features.contains(required_features) {
            return Err(VulkanError::Init(format!(
                "格式 {0:?} 的 optimal tiling features {features:?} 不含所需 {required_features:?},贴图无法按该使用角色使用",
                spec.format
            )));
        }
        let blit_ok = features.contains(
            vk::FormatFeatureFlags::BLIT_SRC
                | vk::FormatFeatureFlags::BLIT_DST
                | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
        );
        let mip_levels = if is_block_compressed(spec.format) || blit_ok {
            spec.mip_levels.max(1)
        } else {
            1
        };
        let image = unsafe {
            device.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(spec.format)
                    .extent(vk::Extent3D {
                        width: spec.width,
                        height: spec.height,
                        depth: 1,
                    })
                    .mip_levels(mip_levels)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(usage)
                    .sharing_mode(if sharing_families.len() >= 2 {
                        vk::SharingMode::CONCURRENT
                    } else {
                        vk::SharingMode::EXCLUSIVE
                    })
                    .queue_family_indices(sharing_families)
                    .initial_layout(vk::ImageLayout::UNDEFINED),
                None,
            )
        }?;
        let result = unsafe {
            Self::create_inner(device, contract, spec, usage, features, mip_levels, image)
        };
        if result.is_err() {
            unsafe { device.destroy_image(image, None) };
        }
        result
    }

    /// 为刚创建的 `vk::Image` 绑定显存并创建主视图；任一步失败时自行回滚已创建的内存。
    ///
    /// # Safety
    /// `image` 必须是由 `device` 刚创建、尚未绑定显存且在返回前不会由调用方释放的合法 `vk::Image`。
    unsafe fn create_inner(
        device: &Device,
        contract: &MemoryContract,
        spec: &ImageSpec,
        usage: vk::ImageUsageFlags,
        features: vk::FormatFeatureFlags,
        mip_levels: u32,
        image: vk::Image,
    ) -> Result<Self> {
        unsafe {
            let bound = create_bound_image_memory(device, contract, image)?;
            let view = device
                .create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(spec.format)
                        .subresource_range(
                            vk::ImageSubresourceRange::default()
                                .aspect_mask(vk::ImageAspectFlags::COLOR)
                                .level_count(mip_levels)
                                .layer_count(1),
                        ),
                    None,
                )
                .inspect_err(|_| device.free_memory(bound.memory, None))?;
            let heap = contract.heap_of_type(bound.memory_type);
            debug!(
                "贴图按契约就绪: {0:?} {1}×{2} → requirements 分配 {reqs_size}B(对齐 {reqs_alignment}B), \
                 内存类型 {memory_type} 堆 {heap_index}({heap_size}B, {heap_flags:?}), \
                 usage {usage:?} 全含于 optimal features {features:?}, mip 链 {mip_levels} 级",
                spec.format,
                spec.width,
                spec.height,
                reqs_size = bound.size,
                reqs_alignment = bound.alignment,
                memory_type = bound.memory_type,
                heap_index = contract.heap_index_of_type(bound.memory_type),
                heap_size = heap.size,
                heap_flags = heap.flags,
            );
            Ok(Self {
                device: device.clone(),
                image,
                memory: bound.memory,
                view,
                width: spec.width,
                height: spec.height,
                format: spec.format,
                mip_levels,
                alloc_bytes: bound.size,
            })
        }
    }

    #[must_use]
    pub fn image(&self) -> vk::Image {
        self.image
    }

    #[must_use]
    pub fn view(&self) -> vk::ImageView {
        self.view
    }

    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    #[must_use]
    pub fn format(&self) -> vk::Format {
        self.format
    }

    /// 供界面与诊断展示的人类可读像素/压缩格式名（零堆分配）。
    #[must_use]
    pub fn format_label(&self) -> &'static str {
        format_label_zh(self.format)
    }

    #[must_use]
    pub fn mip_levels(&self) -> u32 {
        self.mip_levels
    }

    #[must_use]
    pub fn alloc_bytes(&self) -> u64 {
        self.alloc_bytes
    }
}

// # Safety：ash 句柄本质是整数，不指向 Rust 内存；创建/销毁只在持有方，方法只读句柄
unsafe impl Send for GpuImage {}
unsafe impl Sync for GpuImage {}

impl Drop for GpuImage {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_image_view(self.view, None);
            self.device.destroy_image(self.image, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

/// 将常见贴图 Vulkan 格式映射为简洁可读标签（BC7/BC5/BC3/BC1/RGBA8/RGBA16F 等）。
#[must_use]
pub fn format_label_zh(format: vk::Format) -> &'static str {
    match format {
        vk::Format::BC7_SRGB_BLOCK => "BC7 sRGB",
        vk::Format::BC7_UNORM_BLOCK => "BC7 UNORM",
        vk::Format::BC5_UNORM_BLOCK => "BC5 UNORM",
        vk::Format::BC5_SNORM_BLOCK => "BC5 SNORM",
        vk::Format::BC3_SRGB_BLOCK => "BC3 sRGB",
        vk::Format::BC3_UNORM_BLOCK => "BC3 UNORM",
        vk::Format::BC1_RGBA_SRGB_BLOCK | vk::Format::BC1_RGB_SRGB_BLOCK => "BC1 sRGB",
        vk::Format::BC1_RGBA_UNORM_BLOCK | vk::Format::BC1_RGB_UNORM_BLOCK => "BC1 UNORM",
        vk::Format::BC4_UNORM_BLOCK => "BC4 UNORM",
        vk::Format::R8G8B8A8_SRGB => "RGBA8 sRGB",
        vk::Format::R8G8B8A8_UNORM => "RGBA8 UNORM",
        vk::Format::B8G8R8A8_SRGB => "BGRA8 sRGB",
        vk::Format::B8G8R8A8_UNORM => "BGRA8 UNORM",
        vk::Format::R16G16B16A16_SFLOAT => "RGBA16F",
        vk::Format::R32G32B32A32_SFLOAT => "RGBA32F",
        vk::Format::R8_UNORM => "R8 UNORM",
        vk::Format::R8G8_UNORM => "RG8 UNORM",
        _ => "其他格式",
    }
}
