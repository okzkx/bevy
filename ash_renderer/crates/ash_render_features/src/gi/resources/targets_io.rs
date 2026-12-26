//! SCGI 目标图 RAII 封装（图像 + 内存 + 视图同生共死）与同步读回辅助。

use ash::{vk, Device};

use ash_render_core::core::device::buffer::create_bound_image_memory;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::device::one_shot_readback::readback_image_region;
use ash_render_core::error::Result;

/// 独占一张 SCGI 2D 图像、绑定显存与默认 2D 视图；析构按 `view → image → memory` 逆序释放。
pub(super) struct ScgiImage {
    device: Device,
    pub(super) image: vk::Image,
    pub(super) view: vk::ImageView,
    memory: vk::DeviceMemory,
}

impl Drop for ScgiImage {
    fn drop(&mut self) {
        unsafe {
            if self.view != vk::ImageView::null() {
                self.device.destroy_image_view(self.view, None);
            }
            self.device.destroy_image(self.image, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

/// 创建一张 SCGI 2D 存储/采样图像及其默认 2D 视图；中途任意失败由 RAII 立即回收。
pub(super) fn create_target(
    ctx: &Context,
    extent: vk::Extent2D,
    format: vk::Format,
) -> Result<ScgiImage> {
    let device = &ctx.device;
    let image = unsafe {
        device.create_image(
            &vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(format)
                .extent(vk::Extent3D {
                    width: extent.width.max(1),
                    height: extent.height.max(1),
                    depth: 1,
                })
                .mip_levels(1)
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
    let mut handle = ScgiImage {
        device: device.clone(),
        image,
        view: vk::ImageView::null(),
        memory: bound.memory,
    };
    let range = vk::ImageSubresourceRange::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .level_count(1)
        .layer_count(1);
    handle.view = unsafe {
        device.create_image_view(
            &vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(format)
                .subresource_range(range),
            None,
        )?
    };
    Ok(handle)
}

/// 同步读回全分辨率辐照度图（`RGBA16F`，委托底座回读并恢复 `GENERAL` 布局）。
pub(super) fn readback_irradiance_image(
    ctx: &Context,
    image: vk::Image,
    extent: vk::Extent2D,
    bytes_per_texel: u64,
) -> Result<Vec<u8>> {
    readback_image_region(
        ctx,
        image,
        vk::ImageAspectFlags::COLOR,
        vk::ImageLayout::GENERAL,
        vk::Offset2D { x: 0, y: 0 },
        extent,
        bytes_per_texel,
    )
}
