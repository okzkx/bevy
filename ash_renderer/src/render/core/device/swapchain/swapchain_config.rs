//! 交换链规格协商、合法性校验与构造期回滚护栏。

use ash::{khr::swapchain, vk, Device};
use bevy::log::info;

use crate::common::error::{Result, VulkanError};

use super::super::context::Context;
use super::SWAPCHAIN_COLOR_FORMAT;

/// `Swapchain::create` 中途失败时的回滚护栏：析构时销毁已建成的对象；成功后取走句柄变空操作。
pub(super) struct SwapchainBuildGuard {
    pub(super) fns: swapchain::Device,
    pub(super) device: Device,
    pub(super) swapchain: vk::SwapchainKHR,
    pub(super) views: Vec<vk::ImageView>,
    pub(super) semaphores: Vec<vk::Semaphore>,
}

impl Drop for SwapchainBuildGuard {
    fn drop(&mut self) {
        unsafe {
            for semaphore in self.semaphores.drain(..) {
                self.device.destroy_semaphore(semaphore, None);
            }
            for view in self.views.drain(..) {
                self.device.destroy_image_view(view, None);
            }
            if self.swapchain != vk::SwapchainKHR::null() {
                self.fns.destroy_swapchain(self.swapchain, None);
            }
        }
    }
}

/// 交换链创建协商后的完整配置快照。
pub(super) struct SwapchainConfig {
    pub(super) surface_format: vk::SurfaceFormatKHR,
    pub(super) view_format: vk::Format,
    pub(super) extent: vk::Extent2D,
    pub(super) composite_alpha: vk::CompositeAlphaFlagsKHR,
    pub(super) present_mode: vk::PresentModeKHR,
    pub(super) image_count: u32,
    pub(super) current_transform: vk::SurfaceTransformFlagsKHR,
}

/// 校验 swapchain 尺寸合法性：拒绝未定型（`u32::MAX`）与最小化零尺寸（防 `VUID-01689`）。
pub(super) fn validate_swapchain_extent(extent: vk::Extent2D) -> Result<vk::Extent2D> {
    if extent.width == u32::MAX || extent.height == u32::MAX {
        return Err(VulkanError::Init(
            "current_extent 未定义（窗口尚未定型），不做显式尺寸回退".into(),
        ));
    }
    if extent.width == 0 || extent.height == 0 {
        return Err(VulkanError::Init(format!(
            "swapchain 尺寸不得为零（{}x{}）",
            extent.width, extent.height
        )));
    }
    Ok(extent)
}

/// 从 `supported_composite_alpha` 选择可用合成模式：优先 `OPAQUE`，不支持时按序回退。
pub(super) fn pick_composite_alpha(
    supported: vk::CompositeAlphaFlagsKHR,
) -> Result<vk::CompositeAlphaFlagsKHR> {
    for candidate in [
        vk::CompositeAlphaFlagsKHR::OPAQUE,
        vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
        vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
        vk::CompositeAlphaFlagsKHR::INHERIT,
    ] {
        if supported.contains(candidate) {
            return Ok(candidate);
        }
    }
    Err(VulkanError::Init(format!(
        "surface 不支持任何合法 compositeAlpha 模式（supported={supported:?}）"
    )))
}

/// 查询 surface 能力并协商格式、SRGB view 别名、尺寸、合成模式、呈现模式与图像数。
pub(super) fn resolve_swapchain_config(ctx: &Context) -> Result<SwapchainConfig> {
    let caps = unsafe {
        ctx.surface_fns
            .get_physical_device_surface_capabilities(ctx.physical_device, ctx.surface)
    }?;
    let formats = unsafe {
        ctx.surface_fns
            .get_physical_device_surface_formats(ctx.physical_device, ctx.surface)
    }?;
    if formats.is_empty() {
        return Err(VulkanError::Init("surface 无可用格式".into()));
    }
    // 输出编码：BGRA8-UNORM 底板 + SRGB view 别名。格式是管线配方的常量，不支持显式报错退出。
    let surface_format = formats
        .iter()
        .find(|f| f.format == vk::Format::B8G8R8A8_UNORM)
        .copied()
        .ok_or_else(|| {
            VulkanError::Init(format!(
                "surface 不支持 BGRA8-UNORM（候选：{:?}）——swapchain 格式是管线配方的常量，不静默降级",
                formats.iter().map(|f| f.format).collect::<Vec<_>>()
            ))
        })?;
    let view_format = srgb_alias_if_supported(ctx, SWAPCHAIN_COLOR_FORMAT).ok_or_else(|| {
        VulkanError::Init(
            "BGRA8-UNORM 无 SRGB view 别名（扩展/格式支持不足）——输出编码方案无法生效，显式退出"
                .to_owned(),
        )
    })?;
    info!("输出编码：UNORM 底板 + SRGB view 别名（ROP 写出自动编码，着色器全程线性）");

    let extent = validate_swapchain_extent(caps.current_extent)?;
    let composite_alpha = pick_composite_alpha(caps.supported_composite_alpha)?;

    // MAILBOX 优先：新帧直接替换还没上屏的帧，acquire 不排队；FIFO 作必有兜底。
    let present_modes = unsafe {
        ctx.surface_fns
            .get_physical_device_surface_present_modes(ctx.physical_device, ctx.surface)
    }?;
    let present_mode = if present_modes.contains(&vk::PresentModeKHR::MAILBOX) {
        vk::PresentModeKHR::MAILBOX
    } else {
        vk::PresentModeKHR::FIFO
    };
    let mut image_count = caps.min_image_count + 1;
    if present_mode == vk::PresentModeKHR::MAILBOX && image_count < 3 {
        image_count = 3;
    }
    if caps.max_image_count > 0 && image_count > caps.max_image_count {
        image_count = caps.max_image_count;
    }

    Ok(SwapchainConfig {
        surface_format,
        view_format,
        extent,
        composite_alpha,
        present_mode,
        image_count,
        current_transform: caps.current_transform,
    })
}

fn srgb_alias_if_supported(ctx: &Context, srgb: vk::Format) -> Option<vk::Format> {
    let features = unsafe {
        ctx.instance
            .get_physical_device_format_properties(ctx.physical_device, srgb)
    }
    .optimal_tiling_features;
    features
        .contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT)
        .then_some(srgb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swapchain_extent_rejects_zero_and_undefined() {
        assert!(validate_swapchain_extent(vk::Extent2D { width: 0, height: 900 }).is_err());
        assert!(validate_swapchain_extent(vk::Extent2D { width: 1600, height: 0 }).is_err());
        assert!(validate_swapchain_extent(vk::Extent2D {
            width: u32::MAX,
            height: 900,
        })
        .is_err());
        assert_eq!(
            validate_swapchain_extent(vk::Extent2D {
                width: 1600,
                height: 900,
            })
            .unwrap(),
            vk::Extent2D {
                width: 1600,
                height: 900,
            }
        );
    }

    #[test]
    fn composite_alpha_prefers_opaque_and_falls_back() {
        assert_eq!(
            pick_composite_alpha(
                vk::CompositeAlphaFlagsKHR::OPAQUE | vk::CompositeAlphaFlagsKHR::INHERIT
            )
            .unwrap(),
            vk::CompositeAlphaFlagsKHR::OPAQUE
        );
        assert_eq!(
            pick_composite_alpha(vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED).unwrap(),
            vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED
        );
        assert!(pick_composite_alpha(vk::CompositeAlphaFlagsKHR::empty()).is_err());
    }
}
