//! 交换链：窗口尺寸一变就整体重建，images、views、格式、尺寸全换。
//!
//! 帧槽对象（fence、image_available、命令缓冲）跨重建复用，不归这里管；
//! render_finished 信号量按 image 分配，挂在本结构下随重建一起换（原因见 `core/frame_pool.rs` 模块注释）。

mod swapchain_config;

use ash::{khr::swapchain, vk, Device};
use bevy::log::info;

use crate::error::{Result, VulkanError};

use super::context::Context;
use self::swapchain_config::{resolve_swapchain_config, SwapchainBuildGuard, SwapchainConfig};

/// swapchain 输出格式常量：BGRA8-UNORM 底板的 SRGB view 别名。
/// [`Swapchain::new`] 拿不到这个 view 格式就报错，所以 view_format 恒等于它——管线配方按此常量声明附件。
pub const SWAPCHAIN_COLOR_FORMAT: vk::Format = vk::Format::B8G8R8A8_SRGB;

/// acquire 成功的两种结局（OUT_OF_DATE 走 `Err`）。`Suboptimal` 也拿到了图：照常画完这帧，之后再重建。
#[derive(Debug, Clone, Copy)]
pub enum AcquireOutcome {
    Ready(u32),
    Suboptimal(u32),
}

/// present 成功的两种结局。`Suboptimal` 表示这帧已交出，之后需要重建。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentOutcome {
    Done,
    Suboptimal,
}

/// 一次 acquire 的整套产物：本帧的呈现目标与提交信号量。四个值同属一个 image index，
/// 跟着 acquire 走、不按帧槽轮转（与帧槽对象的分界见 `core/frame_pool.rs` 模块注释）。
#[derive(Debug, Clone, Copy)]
pub struct PresentTarget {
    /// 本帧渲染写入的 swapchain image。
    pub image: vk::Image,
    /// 同一张图的 SRGB view（写入用）。
    pub view: vk::ImageView,
    /// 当前呈现尺寸（视口/清屏区）。
    pub extent: vk::Extent2D,
    /// 渲染完成信号量：queue_submit signal，present 等它。
    pub render_finished: vk::Semaphore,
}

#[derive(bevy::prelude::Resource)]
pub struct Swapchain {
    fns: swapchain::Device,
    /// 销毁 image view 和信号量要用
    device: Device,
    pub swapchain: vk::SwapchainKHR,
    pub images: Vec<vk::Image>,
    pub views: Vec<vk::ImageView>,
    /// present 等待的信号量，每张 image 一个。坑：按 acquire 返回的 image index 取用，不是按帧槽轮转。
    pub render_finished: Vec<vk::Semaphore>,
    /// swapchain image 本身的格式，present 直接读它。
    pub format: vk::Format,
    /// 渲染时写入用的 view 格式，恒为 [`SWAPCHAIN_COLOR_FORMAT`]（`format` 的 SRGB 版本，
    /// 写入时硬件自动做 sRGB 编码）。
    pub view_format: vk::Format,
    pub extent: vk::Extent2D,
    /// 驱动报过 OUT_OF_DATE：下次 `rebuild` 不论尺寸都真重建。
    out_of_date: bool,
}

impl Swapchain {
    /// 按窗口当前尺寸建交换链。格式必须是 BGRA8_UNORM（否则报错），呈现模式偏好 MAILBOX（不支持时退回 FIFO）。
    pub fn new(ctx: &Context) -> Result<Self> {
        Self::create(ctx, false)
    }

    fn create(ctx: &Context, is_rebuild: bool) -> Result<Self> {
        let cfg = resolve_swapchain_config(ctx)?;
        Self::create_with_config(ctx, cfg, is_rebuild)
    }

    fn create_with_config(ctx: &Context, cfg: SwapchainConfig, is_rebuild: bool) -> Result<Self> {
        let fns = swapchain::Device::new(&ctx.instance, &ctx.device);

        // 坑：格式清单必须包含 swapchain 自身格式（VUID-VkSwapchainCreateInfoKHR-pNext-07781）；
        // format_list 和 format_list_info 必须活到 create_swapchain 返回（pNext 只存指针）
        let format_list = [cfg.surface_format.format, cfg.view_format];
        let mut format_list_info =
            vk::ImageFormatListCreateInfo::default().view_formats(&format_list);

        let swapchain = unsafe {
            fns.create_swapchain(
                &vk::SwapchainCreateInfoKHR::default()
                    .surface(ctx.surface)
                    .min_image_count(cfg.image_count)
                    .image_format(cfg.surface_format.format)
                    .image_color_space(cfg.surface_format.color_space)
                    .image_extent(cfg.extent)
                    .image_array_layers(1)
                    .image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
                    .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
                    .pre_transform(cfg.current_transform)
                    .composite_alpha(cfg.composite_alpha)
                    .present_mode(cfg.present_mode)
                    .clipped(true)
                    // 坑：有 SRGB view 时必须带这个旗标，否则验证层报 VUID-VkSwapchainCreateInfoKHR-flags-01977
                    .flags(vk::SwapchainCreateFlagsKHR::MUTABLE_FORMAT)
                    .push_next(&mut format_list_info),
                None,
            )
        }?;
        let mut guard = SwapchainBuildGuard {
            fns: fns.clone(),
            device: ctx.device.clone(),
            swapchain,
            views: Vec::new(),
            semaphores: Vec::new(),
        };
        let images = unsafe { fns.get_swapchain_images(swapchain) }?;
        guard.views.reserve(images.len());
        for &image in &images {
            guard.views.push(unsafe {
                ctx.device.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(cfg.view_format)
                        .subresource_range(
                            vk::ImageSubresourceRange::default()
                                .aspect_mask(vk::ImageAspectFlags::COLOR)
                                .level_count(1)
                                .layer_count(1),
                        ),
                    None,
                )
            }?);
        }

        guard.semaphores.reserve(images.len());
        for _ in &images {
            guard.semaphores.push(unsafe {
                ctx.device
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
            }?);
        }

        let tag = if is_rebuild {
            "swapchain 重建就绪"
        } else {
            "[startup] swapchain 就绪"
        };
        info!(
            "{tag}: {}x{}，{} images，底板 {:?} / 渲染 view {:?}，present={:?}，render_finished 按 image 配 {} 个",
            cfg.extent.width,
            cfg.extent.height,
            images.len(),
            cfg.surface_format.format,
            cfg.view_format,
            cfg.present_mode,
            guard.semaphores.len(),
        );

        let views = std::mem::take(&mut guard.views);
        let render_finished = std::mem::take(&mut guard.semaphores);
        let swapchain = std::mem::replace(&mut guard.swapchain, vk::SwapchainKHR::null());
        Ok(Self {
            fns,
            device: ctx.device.clone(),
            swapchain,
            images,
            views,
            render_finished,
            format: cfg.surface_format.format,
            view_format: cfg.view_format,
            extent: cfg.extent,
            out_of_date: false,
        })
    }

    /// 记下"驱动报过 OUT_OF_DATE"。坑：显示模式切换/换显示器时表面失配但尺寸不变，
    /// 不标记的话 `rebuild` 按尺寸相等早退，之后每帧 acquire 都过时、画面不恢复。
    pub fn mark_out_of_date(&mut self) {
        self.out_of_date = true;
    }

    /// 帧首是否待重建（acquire 次优/过时置位，`rebuild` 成功即清）。
    pub fn pending_rebuild(&self) -> bool {
        self.out_of_date
    }

    /// 判断当前是否确实需要重建交换链：最小化（extent=0）或尺寸未变且未过时返回 `Ok(false)`。
    pub fn needs_rebuild(&self, ctx: &Context) -> Result<bool> {
        let caps = unsafe {
            ctx.surface_fns
                .get_physical_device_surface_capabilities(ctx.physical_device, ctx.surface)
        }?;
        // 0 尺寸不能建 swapchain：保留旧的，窗口恢复后会再收到 resize
        if caps.current_extent.width == 0 || caps.current_extent.height == 0 {
            info!("窗口最小化（extent=0），swapchain 暂不重建");
            return Ok(false);
        }
        // 坑：上次重建失败会留下空壳（句柄 null、extent 是旧值），尺寸相等也必须重建，否则之后每帧都拿 null 去 acquire
        Ok(!(caps.current_extent == self.extent
            && self.swapchain != vk::SwapchainKHR::null()
            && !self.out_of_date))
    }

    /// 在调用方已完成 `device_wait_idle()` 排空的前提下原地重建交换链（不重复等待 GPU）。
    ///
    /// 先完成 surface 能力与格式协商，全部通过后再拆旧建新，避免协商失败时把原可用交换链拆成空壳；
    /// 若建新阶段失败则保留 `out_of_date = true` 供后续帧重试。
    ///
    /// # Errors
    /// surface 协商失败，或新交换链、image view、信号量创建失败。
    pub fn rebuild_idle(&mut self, ctx: &Context) -> Result<()> {
        let cfg = resolve_swapchain_config(ctx)?;
        // 坑：不能在持有旧交换链时直接创建新交换链（未传 oldSwapchain），先拆旧再按已协商配置建新
        self.destroy();
        match Self::create_with_config(ctx, cfg, true) {
            Ok(rebuilt) => {
                *self = rebuilt;
                Ok(())
            }
            Err(err) => {
                self.out_of_date = true;
                Err(err)
            }
        }
    }

    /// 窗口尺寸变化或 OUT_OF_DATE 后重建。窗口最小化（尺寸为 0），或尺寸没变且未过时，什么都不做。
    ///
    /// 坑：一次真重建约 60ms，调用方必须去抖（`driver/resize.rs` 的 `ResizeGate`），不要拖拽中每步都调。
    pub fn rebuild(&mut self, ctx: &Context) -> Result<()> {
        if !self.needs_rebuild(ctx)? {
            return Ok(());
        }
        // 在飞帧还在用旧 image，先等 GPU 全部做完再拆。
        unsafe { ctx.device.device_wait_idle() }?;
        self.rebuild_idle(ctx)
    }

    /// 销毁 views、信号量和 swapchain。可重复调用：拆完句柄清空，再调是空操作。
    /// 不等 GPU，调用方要先保证没有在用的帧（见 `rebuild`）。
    fn destroy(&mut self) {
        for view in self.views.drain(..) {
            unsafe { self.device.destroy_image_view(view, None) };
        }
        for sem in self.render_finished.drain(..) {
            unsafe { self.device.destroy_semaphore(sem, None) };
        }
        if self.swapchain != vk::SwapchainKHR::null() {
            unsafe { self.fns.destroy_swapchain(self.swapchain, None) };
            self.swapchain = vk::SwapchainKHR::null();
        }
        // swapchain 图像归 swapchain 所有，销毁后立即清空防残留悬空句柄
        self.images.clear();
    }

    /// 取下一张可画的 image；这张图真正可写时 `semaphore` 被置位。
    /// 句柄为空或驱动报 OUT_OF_DATE 返回 [`VulkanError::SwapchainOutOfDate`]。
    pub fn acquire(&self, semaphore: vk::Semaphore) -> Result<AcquireOutcome> {
        if self.swapchain == vk::SwapchainKHR::null() {
            return Err(VulkanError::SwapchainOutOfDate);
        }
        match unsafe {
            self.fns
                .acquire_next_image(self.swapchain, u64::MAX, semaphore, vk::Fence::null())
        } {
            Ok((index, suboptimal)) => Ok(if suboptimal {
                AcquireOutcome::Suboptimal(index)
            } else {
                AcquireOutcome::Ready(index)
            }),
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => Err(VulkanError::SwapchainOutOfDate),
            Err(e) => Err(e.into()),
        }
    }

    /// 取下一张可画的 image 并就地消化过时状态：
    /// - `Ok(Some(index))`：拿到可用图像（`Suboptimal` 会顺手置 `out_of_date` 供下帧首重建）；
    /// - `Ok(None)`：交换链已过时（已置 `out_of_date`），调用方本帧让路；
    /// - `Err(err)`：其他 Vulkan 真失败，由顶层按致命错误冒泡。
    pub fn acquire_index(&mut self, semaphore: vk::Semaphore) -> Result<Option<u32>> {
        match self.acquire(semaphore) {
            Ok(AcquireOutcome::Ready(index)) => Ok(Some(index)),
            Ok(AcquireOutcome::Suboptimal(index)) => {
                self.mark_out_of_date();
                Ok(Some(index))
            }
            Err(VulkanError::SwapchainOutOfDate) => {
                self.mark_out_of_date();
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// 按 acquire 返回的 index 取本帧呈现目标。
    pub fn target(&self, index: u32) -> PresentTarget {
        PresentTarget {
            image: self.images[index as usize],
            view: self.views[index as usize],
            extent: self.extent,
            render_finished: self.render_finished[index as usize],
        }
    }

    /// 等 `wait_semaphore` 后把 image 交给显示，并就地消化过时。
    pub fn present_digest(
        &mut self,
        queue: vk::Queue,
        wait_semaphore: vk::Semaphore,
        index: u32,
    ) -> Option<VulkanError> {
        match self.present(queue, wait_semaphore, index) {
            Ok(PresentOutcome::Suboptimal) => {
                self.mark_out_of_date();
                None
            }
            Ok(PresentOutcome::Done) => None,
            Err(VulkanError::SwapchainOutOfDate) => {
                self.mark_out_of_date();
                None
            }
            Err(e) => Some(e),
        }
    }

    fn present(
        &self,
        queue: vk::Queue,
        wait_semaphore: vk::Semaphore,
        index: u32,
    ) -> Result<PresentOutcome> {
        let wait = [wait_semaphore];
        let swapchains = [self.swapchain];
        let indices = [index];
        match unsafe {
            self.fns.queue_present(
                queue,
                &vk::PresentInfoKHR::default()
                    .wait_semaphores(&wait)
                    .swapchains(&swapchains)
                    .image_indices(&indices),
            )
        } {
            Ok(suboptimal) => Ok(if suboptimal {
                PresentOutcome::Suboptimal
            } else {
                PresentOutcome::Done
            }),
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => Err(VulkanError::SwapchainOutOfDate),
            Err(e) => Err(e.into()),
        }
    }
}

impl Drop for Swapchain {
    fn drop(&mut self) {
        self.destroy();
    }
}
