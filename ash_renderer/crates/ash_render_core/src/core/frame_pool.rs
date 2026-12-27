//! 帧槽：命令池/命令缓冲 + 每槽 image_available、in_flight fence、深度附件。
//!
//! `MAX_FRAMES_IN_FLIGHT` 组轮转复用，CPU 最多领先 GPU 这么多帧。帧槽与 swapchain image 是两个
//! 独立循环，重建 swapchain 时帧槽对象原地不动：
//! - in_flight fence：GPU → CPU，按帧槽轮转，CPU 等它才重录本槽；
//! - image_available：present engine → GPU，按帧槽轮转。复用安全：同槽两次 acquire 隔
//!   `MAX_FRAMES_IN_FLIGHT` 帧，且 fence 保证上一轮提交已执行完（提交失败一律报错退出，不会留下
//!   signal 了没人等的信号量）；
//! - render_finished：GPU → present engine，**按 swapchain image 分配**，住在
//!   [`crate::core::device::swapchain::Swapchain`]。fence 只证明提交执行完，不证明 present engine 已消费完；
//!   同一 image 被再次 acquire 才证明它上一轮 present 已完成。
//! - 深度附件按帧槽各一份（本体见 [`crate::core::target::depth`]）。同步证据：在飞的两帧
//!   各用各的深度图；同槽两次使用之间隔着 `wait_for_slot` 的 fence。尺寸随 swapchain 重建
//!   （[`FramePool::rebuild_depth`]）。

use std::slice;

use ash::{vk, Device};
use bevy::log::{debug, info};

use crate::error::Result;
use crate::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use crate::core::device::transfer::{Ticket, Uploader};
use crate::core::target::depth::DepthTarget;

/// 一项提交等待：等哪个信号量、从哪个阶段前卡、timeline 等到几号。
/// binary 信号量 value 填 0 占位（TimelineSemaphoreSubmitInfo 要求与 wait 信号量同长，binary 忽略该值）。
pub struct SubmitWait {
    pub semaphore: vk::Semaphore,
    pub dst_stage: vk::PipelineStageFlags,
    pub value: u64,
}

/// 图形提交对上传队列的跨队列等待：备料时刻的票据快照 + 票据信号量。
/// 快照前的所有上传都归本帧等（GPU 侧 ALL_COMMANDS 等待，CPU 不阻塞）；这个等待同时保证
/// transfer 写的跨队列可见性（池/贴图 CONCURRENT 共享，没有所有权屏障）。
/// fallback 白图在初始化时就上传了，正常帧票据非 0；0 只在启动后从未上传时出现。
#[derive(Clone, Copy)]
pub struct UploadWait {
    /// 备料时刻已发出的最高票据（0 = 从未上传）。
    ticket: Ticket,
    /// 上传队列的 timeline 票据信号量（全工程唯一，每帧引用同一个）。
    semaphore: vk::Semaphore,
}

impl UploadWait {
    /// 备料点取快照。时序契约：必须在 overlay 图集整传之后取——图集批可能多发一张
    /// 票据，取早了本帧 UI 贴图不在等待值里，图形队列读到未完成的 transfer 写。
    pub fn snapshot(uploader: &Uploader) -> Self {
        Self {
            ticket: uploader.last_issued_ticket(),
            semaphore: uploader.ticket_semaphore(),
        }
    }

    /// 本帧对上传队列的等待项；票 0 = 从未上传，无此项（不能等 0 值，VUID-03242）。
    #[must_use]
    pub fn entry(self) -> Option<SubmitWait> {
        (self.ticket != 0).then_some(SubmitWait {
            semaphore: self.semaphore,
            dst_stage: vk::PipelineStageFlags::ALL_COMMANDS,
            value: self.ticket,
        })
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn from_raw_for_test(ticket: Ticket, semaphore: vk::Semaphore) -> Self {
        Self { ticket, semaphore }
    }
}

/// 一组在飞资源（同步方向见模块注释）。
pub struct Frame {
    pub command_buffer: vk::CommandBuffer,
    pub image_available: vk::Semaphore,
    pub in_flight: vk::Fence,
    /// 本槽的深度附件（D32_SFLOAT，随 swapchain 尺寸重建）。
    pub depth: DepthTarget,
}

/// 建帧槽途中失败时回收已建的同步对象与命令池（命令缓冲随池释放）。
struct FramePoolBuildGuard<'a> {
    device: &'a Device,
    command_pool: vk::CommandPool,
    image_available: Vec<vk::Semaphore>,
    fences: Vec<vk::Fence>,
}

impl Drop for FramePoolBuildGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            for fence in self.fences.drain(..) {
                self.device.destroy_fence(fence, None);
            }
            for semaphore in self.image_available.drain(..) {
                self.device.destroy_semaphore(semaphore, None);
            }
            if self.command_pool != vk::CommandPool::null() {
                self.device.destroy_command_pool(self.command_pool, None);
            }
        }
    }
}

#[derive(bevy::prelude::Resource)]
pub struct FramePool {
    device: Device,
    /// 图形队列（本池提交帧用；全程不变，与 device 同为出生一次的固定物）。
    queue: vk::Queue,
    command_pool: vk::CommandPool,
    frames: Vec<Frame>,
    /// 当前帧槽号，与 swapchain 的 image index 无关。
    current: usize,
    /// 深度附件当前尺寸（rebuild_depth 据此判断是否需要重建）。
    depth_extent: vk::Extent2D,
}

impl FramePool {
    /// 建命令池/命令缓冲 + 每槽信号量/fence/深度附件（尺寸取 swapchain 首建 extent）。
    ///
    /// # Errors
    /// 命令池/命令缓冲/信号量/fence/深度附件创建失败。
    pub fn new(ctx: &Context, swapchain_extent: vk::Extent2D) -> Result<Self> {
        let command_pool = unsafe {
            ctx.device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    // 单线程录制、每帧整体重录，按缓冲单独重置即可
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
                    .queue_family_index(ctx.queue_family_index),
                None,
            )
        }?;
        let mut guard = FramePoolBuildGuard {
            device: &ctx.device,
            command_pool,
            image_available: Vec::with_capacity(MAX_FRAMES_IN_FLIGHT),
            fences: Vec::with_capacity(MAX_FRAMES_IN_FLIGHT),
        };
        let command_buffers = unsafe {
            ctx.device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(command_pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(MAX_FRAMES_IN_FLIGHT as u32),
            )
        }?;
        let depths = (0..MAX_FRAMES_IN_FLIGHT)
            .map(|_| DepthTarget::new(ctx, swapchain_extent))
            .collect::<Result<Vec<_>>>()?;
        for _ in 0..MAX_FRAMES_IN_FLIGHT {
            guard.image_available.push(unsafe {
                ctx.device
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
            }?);
            guard.fences.push(unsafe {
                ctx.device.create_fence(
                    &vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED),
                    None,
                )
            }?);
        }
        // 全部建成：所有权从 guard 移交给帧槽
        let frames = command_buffers
            .into_iter()
            .zip(depths)
            .zip(guard.image_available.drain(..).zip(guard.fences.drain(..)))
            .map(
                |((command_buffer, depth), (image_available, in_flight))| Frame {
                    command_buffer,
                    image_available,
                    in_flight,
                    depth,
                },
            )
            .collect();
        let command_pool = std::mem::replace(&mut guard.command_pool, vk::CommandPool::null());
        info!(
            "[startup] 帧资源就绪：{MAX_FRAMES_IN_FLIGHT} 组在飞（命令缓冲 + image_available + fence + 深度附件 D32_SFLOAT {}x{}；render_finished 按 image 住在 Swapchain）",
            swapchain_extent.width, swapchain_extent.height,
        );
        Ok(Self {
            device: ctx.device.clone(),
            queue: ctx.queue,
            command_pool,
            frames,
            current: 0,
            depth_extent: swapchain_extent,
        })
    }

    /// 逻辑设备句柄（整帧录制与提交消费）。
    #[must_use]
    pub fn device(&self) -> &Device {
        &self.device
    }

    /// 图形队列句柄（整帧提交消费）。
    #[must_use]
    pub fn queue(&self) -> vk::Queue {
        self.queue
    }

    /// 按槽号取在飞帧资源。
    #[must_use]
    pub fn frame(&self, slot: usize) -> &Frame {
        &self.frames[slot]
    }

    /// 当前帧槽。与 `wait_for_slot` 之间不得 `advance`。
    pub fn current(&self) -> &Frame {
        &self.frames[self.current]
    }

    /// 当前帧槽号。
    #[must_use]
    pub fn current_index(&self) -> usize {
        self.current
    }

    /// 第 `slot` 帧槽的深度 image（Hi-Z 归约的源）。
    #[must_use]
    pub fn depth_image(&self, slot: usize) -> vk::Image {
        self.frames[slot].depth.image
    }

    /// 第 `slot` 帧槽的深度视图（G-buffer 采样集 b3）。
    #[must_use]
    pub fn depth_view(&self, slot: usize) -> vk::ImageView {
        self.frames[slot].depth.view
    }

    /// 轮转到下一帧槽（提交后调用）。
    pub fn advance(&mut self) {
        self.current = (self.current + 1) % self.frames.len();
    }

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下随新尺寸重建深度附件；extent 没变跳过。
    ///
    /// # Errors
    /// 新深度附件创建失败。
    pub fn rebuild_depth_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        if self.depth_extent == extent {
            return Ok(());
        }
        // 全部新深度附件创建成功后再原子替换，避免中途失败导致各帧槽尺寸不一致
        let new_depths = (0..self.frames.len())
            .map(|_| DepthTarget::new(ctx, extent))
            .collect::<Result<Vec<_>>>()?;
        for (frame, depth) in self.frames.iter_mut().zip(new_depths) {
            frame.depth = depth;
        }
        self.depth_extent = extent;
        debug!(
            "深度附件随 swapchain 重建: {}x{} × {} 帧槽",
            extent.width,
            extent.height,
            self.frames.len(),
        );
        Ok(())
    }

    /// 深度附件随 swapchain 尺寸重建，extent 没变则什么都不做。由 host 在
    /// `Swapchain::rebuild` 成功后调用；销毁旧深度前先 device_wait_idle（在飞帧可能还在用）。
    ///
    /// # Errors
    /// 等待或新深度附件创建失败。
    pub fn rebuild_depth(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        if self.depth_extent == extent {
            return Ok(());
        }
        unsafe { ctx.device.device_wait_idle() }?;
        self.rebuild_depth_idle(ctx, extent)
    }

    /// 等全部帧槽的在飞提交完成：全部 fence signaled ⇒ 没有命令缓冲还在 GPU 上执行。回收旧资源
    /// 前用它确认 GPU 不再读。只等不重置 fence（同 `wait_for_slot`）。
    ///
    /// # Errors
    /// fence 等待失败（如设备丢失）。
    pub fn wait_all_inflight(&self) -> Result<()> {
        let fences: Vec<vk::Fence> = self.frames.iter().map(|f| f.in_flight).collect();
        unsafe { self.device.wait_for_fences(&fences, true, u64::MAX)? };
        Ok(())
    }

    /// 非阻塞查询指定帧槽的上一轮提交是否已完成（`true` 表示 fence 已 signaled）。
    ///
    /// # Errors
    /// fence 状态查询失败（如设备丢失）。
    pub fn is_slot_fence_signaled(&self, slot: usize) -> Result<bool> {
        let frame = &self.frames[slot];
        Ok(unsafe { self.device.get_fence_status(frame.in_flight) }?)
    }

    /// 等指定帧槽的上一轮提交完成（只等不重置 fence，不重置命令缓冲），供只读/BRP 回读同步。
    ///
    /// # Errors
    /// fence 等待失败（如设备丢失）。
    pub fn wait_slot_fence(&self, slot: usize) -> Result<()> {
        let frame = &self.frames[slot];
        unsafe {
            self.device
                .wait_for_fences(slice::from_ref(&frame.in_flight), true, u64::MAX)?;
        }
        Ok(())
    }

    /// 帧首：等本槽上一轮提交完成，重置命令缓冲（fence 的重置在提交前一刻）。
    ///
    /// 坑：这里只等不重置 fence，重置挪到帧录制提交前一刻。若在帧首重置，
    /// 之后任何提前 return（acquire OUT_OF_DATE / acquire 失败 / 重建失败）都会留下一个永远
    /// 没人 signal 的 fence，下一帧 `wait_for_fences(u64::MAX)` 永久卡死主线程和消息泵。
    ///
    /// # Errors
    /// fence 等待或命令缓冲重置失败（调用方应按致命错误冒泡，不得 warn 后继续）。
    pub fn wait_for_slot(&self) -> Result<()> {
        let frame = &self.frames[self.current];
        unsafe {
            self.device
                .wait_for_fences(slice::from_ref(&frame.in_flight), true, u64::MAX)?;
            self.device
                .reset_command_buffer(frame.command_buffer, vk::CommandBufferResetFlags::empty())?;
        }
        Ok(())
    }
}

impl Drop for FramePool {
    fn drop(&mut self) {
        // 不等 GPU：退出时 teardown_vulkan 已先 device_wait_idle。命令池连带释放命令缓冲；
        // 深度附件随 Frame Drop。
        for frame in self.frames.drain(..) {
            unsafe {
                self.device.destroy_semaphore(frame.image_available, None);
                self.device.destroy_fence(frame.in_flight, None);
            }
        }
        unsafe { self.device.destroy_command_pool(self.command_pool, None) };
    }
}
