//! 颜色渲染目标：image + 独占内存 + view。

use ash::{vk, Device};

use crate::core::device::context::Context;
use crate::error::{Result, VulkanError};

use super::attachment;

/// HDR 中间目标格式：合成、透明层（alpha 混合）和 Bloom 链都写这个格式。
pub const HDR_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;

/// 一张可当颜色附件、也可被采样的图像，独占一块内存。G-buffer、Bloom、SMAA
/// 的中间目标都用它。
pub struct ColorTarget {
    device: Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
}

impl ColorTarget {
    /// image 句柄（布局屏障用）。
    #[must_use]
    pub fn image(&self) -> vk::Image {
        self.image
    }

    /// view 句柄（附件/采样描述符用）。
    #[must_use]
    pub fn view(&self) -> vk::ImageView {
        self.view
    }

    /// 建颜色目标：格式须支持颜色附件 + 采样，`need_blend` 时还须支持混合；任一步失败回收已建对象。
    ///
    /// # Errors
    /// 格式 feature 不足或 Vulkan 创建/分配/绑定失败。
    pub fn new(
        ctx: &Context,
        extent: vk::Extent2D,
        format: vk::Format,
        need_blend: bool,
        role: &str,
    ) -> Result<Self> {
        let features = unsafe {
            ctx.instance
                .get_physical_device_format_properties(ctx.physical_device, format)
        }
        .optimal_tiling_features;
        let required =
            vk::FormatFeatureFlags::COLOR_ATTACHMENT | vk::FormatFeatureFlags::SAMPLED_IMAGE;
        if !features.contains(required) {
            return Err(VulkanError::Init(format!(
                "{role} 格式 {format:?} 的 optimal tiling features {features:?} 不含 {required:?}，G-buffer 无法按该使用角色建立"
            )));
        }
        // 要接透明层混合的目标须支持混合（HDR_FORMAT 规范必支持，仍照查）
        if need_blend && !features.contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT_BLEND) {
            return Err(VulkanError::Init(format!(
                "{role} 格式 {format:?} 不支持 COLOR_ATTACHMENT_BLEND，透明层 blending 前置检查不通过"
            )));
        }
        let a = attachment::create(
            ctx,
            extent,
            format,
            // TRANSFER_SRC：BRP `frame_dump` 的帧取证读回（只加用途旗标，不改绘制行为）
            vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC,
            vk::ImageAspectFlags::COLOR,
        )?;
        Ok(Self {
            device: ctx.device.clone(),
            image: a.image,
            memory: a.memory,
            view: a.view,
        })
    }

    /// 建存储图像目标：compute 以 storage image 写、宿主以 TRANSFER_SRC 拷回，从不作附件。
    /// 光线求交调试图（RGBA16F）用这条路径。
    ///
    /// # Errors
    /// 格式不支持 STORAGE_IMAGE/TRANSFER_SRC，或 Vulkan 创建/分配/绑定失败。
    pub fn new_storage(
        ctx: &Context,
        extent: vk::Extent2D,
        format: vk::Format,
        role: &str,
    ) -> Result<Self> {
        let features = unsafe {
            ctx.instance
                .get_physical_device_format_properties(ctx.physical_device, format)
        }
        .optimal_tiling_features;
        let required = vk::FormatFeatureFlags::STORAGE_IMAGE | vk::FormatFeatureFlags::TRANSFER_SRC;
        if !features.contains(required) {
            return Err(VulkanError::Init(format!(
                "{role} 格式 {format:?} 的 optimal tiling features 不含 {required:?}——该设备不支持按此形态写 storage image"
            )));
        }
        let a = attachment::create(
            ctx,
            extent,
            format,
            vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_SRC,
            vk::ImageAspectFlags::COLOR,
        )?;
        Ok(Self {
            device: ctx.device.clone(),
            image: a.image,
            memory: a.memory,
            view: a.view,
        })
    }

    /// 建「storage 写 + sampled 读」目标：compute 以 storage image 写，片元 pass 再采样读，
    /// 另加 TRANSFER_SRC 给 BRP 回读。半分辨率反射图用这条路径（步进 compute 写、
    /// 合成 pass 读），既有两条构造都给不出这个组合。
    ///
    /// # Errors
    /// 格式不支持 STORAGE_IMAGE/SAMPLED_IMAGE/TRANSFER_SRC，或 Vulkan 创建/分配/绑定失败。
    pub fn new_storage_sampled(
        ctx: &Context,
        extent: vk::Extent2D,
        format: vk::Format,
        role: &str,
    ) -> Result<Self> {
        let features = unsafe {
            ctx.instance
                .get_physical_device_format_properties(ctx.physical_device, format)
        }
        .optimal_tiling_features;
        let required = vk::FormatFeatureFlags::STORAGE_IMAGE
            | vk::FormatFeatureFlags::SAMPLED_IMAGE
            | vk::FormatFeatureFlags::TRANSFER_SRC
            | vk::FormatFeatureFlags::TRANSFER_DST;
        if !features.contains(required) {
            return Err(VulkanError::Init(format!(
                "{role} 格式 {format:?} 的 optimal tiling features 不含 {required:?}——该设备不支持「storage 写 + sampled 读」的同一张图"
            )));
        }
        let a = attachment::create(
            ctx,
            extent,
            format,
            vk::ImageUsageFlags::STORAGE
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC
                // TRANSFER_DST：历史图建好后一次性清成 0（vkCmdClearColorImage），
                // 让「从没写过」的历史严格等于无效（深度 0）。
                | vk::ImageUsageFlags::TRANSFER_DST,
            vk::ImageAspectFlags::COLOR,
        )?;
        Ok(Self {
            device: ctx.device.clone(),
            image: a.image,
            memory: a.memory,
            view: a.view,
        })
    }

    /// 建可清零的采样图目标（`SAMPLED | TRANSFER_DST`），供 1×1 兜底白图等一次性清零采样目标复用。
    ///
    /// # Errors
    /// 格式不支持采样/传输清零或 Vulkan 创建/分配/绑定失败。
    pub fn new_sampled_clearable(
        ctx: &Context,
        extent: vk::Extent2D,
        format: vk::Format,
        role: &str,
    ) -> Result<Self> {
        let features = unsafe {
            ctx.instance
                .get_physical_device_format_properties(ctx.physical_device, format)
        }
        .optimal_tiling_features;
        let required =
            vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::TRANSFER_DST;
        if !features.contains(required) {
            return Err(VulkanError::Init(format!(
                "{role} 格式 {format:?} 的 optimal tiling features 不含 {required:?}"
            )));
        }
        let a = attachment::create(
            ctx,
            extent,
            format,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            vk::ImageAspectFlags::COLOR,
        )?;
        Ok(Self {
            device: ctx.device.clone(),
            image: a.image,
            memory: a.memory,
            view: a.view,
        })
    }
}

impl Drop for ColorTarget {
    fn drop(&mut self) {
        // 不等 GPU：重建路径的等待在 rebuild，退出排空在 teardown
        unsafe {
            self.device.destroy_image_view(self.view, None);
            self.device.destroy_image(self.image, None);
            self.device.free_memory(self.memory, None);
        }
    }
}
