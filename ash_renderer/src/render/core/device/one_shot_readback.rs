//! 诊断回读与一次性命令设施：统一 `OneShotCmd`（瞬态命令池 + 单命令缓冲 + fence）
//! 与 `OneShotReadback`（复用 `GpuBuffer(Readback)` 替换手写 staging）。低频 BRP 读数
//! 方法族与初始化清零共用；不在帧循环热路径内调用——每次独占提交并阻塞到 fence。

use ash::{vk, Device};

use crate::common::error::{Result, VulkanError};

use super::barrier::{ImageBarrier, MemoryBarrierDesc};
use super::buffer::{BufferHandle, BufferRole, GpuBuffer};
use super::context::Context;

/// 一次性命令执行器：瞬态命令池 + 单命令缓冲 + fence，Drop 自动回收。
pub(crate) struct OneShotCmd<'a> {
    device: &'a Device,
    pool: vk::CommandPool,
    pub(crate) cb: vk::CommandBuffer,
    fence: vk::Fence,
}

impl<'a> OneShotCmd<'a> {
    /// 建瞬态命令池与 fence，并以 `ONE_TIME_SUBMIT` 开录 `cb`。
    ///
    /// # Safety
    /// `ctx.device` 合法且寿命覆盖返回值。
    pub(crate) unsafe fn begin(ctx: &'a Context) -> Result<Self> {
        let device = &ctx.device;
        let mut this = Self {
            device,
            pool: vk::CommandPool::null(),
            cb: vk::CommandBuffer::null(),
            fence: vk::Fence::null(),
        };
        unsafe {
            this.pool = device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .flags(vk::CommandPoolCreateFlags::TRANSIENT)
                    .queue_family_index(ctx.queue_family_index),
                None,
            )?;
            this.cb = device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(this.pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )?[0];
            this.fence = device.create_fence(&vk::FenceCreateInfo::default(), None)?;
            device.begin_command_buffer(
                this.cb,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
        }
        Ok(this)
    }

    /// 结束录制、提交至图形队列并等待 fence 完成。
    ///
    /// # Safety
    /// 录入命令引用的 Vulkan 句柄须在等待返回前有效。
    pub(crate) unsafe fn submit_and_wait(self, ctx: &Context) -> Result<()> {
        unsafe {
            self.device.end_command_buffer(self.cb)?;
            self.device.queue_submit(
                ctx.queue,
                &[vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&self.cb))],
                self.fence,
            )?;
            self.device
                .wait_for_fences(std::slice::from_ref(&self.fence), true, u64::MAX)?;
        }
        Ok(())
    }
}

impl Drop for OneShotCmd<'_> {
    fn drop(&mut self) {
        unsafe {
            if self.fence != vk::Fence::null() {
                self.device.destroy_fence(self.fence, None);
            }
            if self.pool != vk::CommandPool::null() {
                self.device.destroy_command_pool(self.pool, None);
            }
        }
    }
}

/// 校验 buffer 回读范围：源句柄非空、长度非零、偏移+长度不溢出。
fn validate_buffer_readback(src: BufferHandle, offset: u64, byte_size: u64) -> Result<()> {
    if src.raw() == vk::Buffer::null() {
        return Err(VulkanError::Init("buffer 回读源句柄为空".to_owned()));
    }
    if byte_size == 0 {
        return Err(VulkanError::Init("buffer 回读字节数不得为零".to_owned()));
    }
    offset
        .checked_add(byte_size)
        .ok_or_else(|| VulkanError::Init(format!("buffer 回读偏移溢出：{offset} + {byte_size}")))?;
    Ok(())
}

/// 校验 `vkCmdFillBuffer` 单条范围（VUID-vkCmdFillBuffer-dstOffset-00024 / size-00027）：
/// buffer 非空、offset 按 4 字节对齐、size 为 `WHOLE_SIZE` 或非零且按 4 字节对齐。
fn validate_fill_range(buffer: vk::Buffer, offset: u64, size: u64) -> Result<()> {
    if buffer == vk::Buffer::null() {
        return Err(VulkanError::Init("fill_device_buffer_ranges 目标句柄为空".to_owned()));
    }
    if !offset.is_multiple_of(4) {
        return Err(VulkanError::Init(format!(
            "fill_device_buffer_ranges 偏移 {offset} 未按 4 字节对齐"
        )));
    }
    if size != vk::WHOLE_SIZE && (size == 0 || !size.is_multiple_of(4)) {
        return Err(VulkanError::Init(format!(
            "fill_device_buffer_ranges 长度 {size} 须为非零 4 的倍数或 WHOLE_SIZE"
        )));
    }
    Ok(())
}

/// 校验图像回读源布局：拒绝 `UNDEFINED` / `PREINITIALIZED`（内容未定义，禁止作为回读源）。
fn validate_readback_layout(layout: vk::ImageLayout) -> Result<()> {
    if matches!(
        layout,
        vk::ImageLayout::UNDEFINED | vk::ImageLayout::PREINITIALIZED
    ) {
        return Err(VulkanError::Init(format!(
            "图像回读源布局非法：{layout:?}（未定义内容不可作为 TRANSFER_SRC 源）"
        )));
    }
    Ok(())
}

/// 把一段 buffer 拷进一次性 staging 并回读到 `out`（从 `offset` 字节起拷 `out.len()` 字节）。
///
/// # Errors
/// 句柄为空/偏移溢出，或 staging 创建/提交/等待失败（设备丢失等）。
pub(crate) fn readback_buffer_range(
    ctx: &Context,
    src: BufferHandle,
    offset: u64,
    out: &mut [u8],
) -> Result<()> {
    // 零长度是合法的诊断输入（对象槽高水位/在场列表为空）：0 字节 buffer 与 0 字节
    // 拷贝都违反规范（VUID-VkBufferCreateInfo-size-00912 / VkBufferCopy-size-01988），直接当成功。
    if out.is_empty() {
        return Ok(());
    }
    let byte_size = out.len() as u64;
    validate_buffer_readback(src, offset, byte_size)?;
    unsafe {
        let device = &ctx.device;
        let readback = OneShotReadback::begin(ctx, byte_size)?;
        // 源 buffer 的写者在前序提交（compute 写标记/索引、transfer 上传等）：
        // 全局内存屏障按提交序把它们纳入第一同步域，拷贝读才见得到写入
        MemoryBarrierDesc {
            src_stage: vk::PipelineStageFlags::ALL_COMMANDS,
            src_access: vk::AccessFlags::MEMORY_WRITE,
            dst_stage: vk::PipelineStageFlags::TRANSFER,
            dst_access: vk::AccessFlags::TRANSFER_READ,
        }
        .record(device, readback.cb);
        let region = vk::BufferCopy::default()
            .src_offset(offset)
            .dst_offset(0)
            .size(byte_size);
        device.cmd_copy_buffer(
            readback.cb,
            src.raw(),
            readback.staging,
            std::slice::from_ref(&region),
        );
        readback.finish_and_read(ctx, out)
    }
}

/// 把一段 buffer 从偏移 0 拷进一次性 staging 并回读到 `out`（拷 `out.len()` 字节）。
///
/// # Errors
/// staging 创建/提交/等待失败（设备丢失等）。
pub(crate) fn readback_buffer(ctx: &Context, src: BufferHandle, out: &mut [u8]) -> Result<()> {
    readback_buffer_range(ctx, src, 0, out)
}

/// 一次性 GPU `vkCmdFillBuffer` 按范围初始化一批设备侧 buffer，尾部补
/// `TRANSFER_WRITE → COMPUTE/VERTEX/FRAGMENT/DRAW_INDIRECT` 屏障并等 fence。
/// 调用方须保证同一 buffer 内的区间互不重叠且句柄存活至返回。
///
/// # Errors
/// 任一范围未按 4B 对齐/句柄为空，或命令池/提交/等待失败。
pub(crate) fn fill_device_buffer_ranges(
    ctx: &Context,
    fills: &[(vk::Buffer, u64, u64, u32)],
) -> Result<()> {
    if fills.is_empty() {
        return Ok(());
    }
    for &(buffer, offset, size, _) in fills {
        validate_fill_range(buffer, offset, size)?;
    }
    unsafe {
        let cmd = OneShotCmd::begin(ctx)?;
        for &(buffer, offset, size, value) in fills {
            ctx.device.cmd_fill_buffer(cmd.cb, buffer, offset, size, value);
        }
        MemoryBarrierDesc {
            src_stage: vk::PipelineStageFlags::TRANSFER,
            src_access: vk::AccessFlags::TRANSFER_WRITE,
            dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER
                | vk::PipelineStageFlags::VERTEX_SHADER
                | vk::PipelineStageFlags::FRAGMENT_SHADER
                | vk::PipelineStageFlags::DRAW_INDIRECT,
            dst_access: vk::AccessFlags::SHADER_READ
                | vk::AccessFlags::SHADER_WRITE
                | vk::AccessFlags::INDIRECT_COMMAND_READ,
        }
        .record(&ctx.device, cmd.cb);
        cmd.submit_and_wait(ctx)
    }
}

/// 一次性 GPU `vkCmdFillBuffer` 初始化一批设备侧 buffer（每个按 4B 常量填满整块）。
///
/// # Errors
/// 命令池/命令缓冲/fence 创建或提交等待失败。
#[allow(dead_code)]
pub(crate) fn fill_device_buffers(ctx: &Context, fills: &[(vk::Buffer, u32)]) -> Result<()> {
    let ranges: Vec<(vk::Buffer, u64, u64, u32)> = fills
        .iter()
        .map(|&(buf, val)| (buf, 0, vk::WHOLE_SIZE, val))
        .collect();
    fill_device_buffer_ranges(ctx, &ranges)
}

/// 回读未压缩 2D 图像的 mip0/layer0 区域，提交结束前恢复原布局。
/// 调用方须保证区域位于图像内、字节数符合格式，且图像具备 TRANSFER_SRC 用途。
///
/// # Errors
/// 句柄为空/布局为 UNDEFINED/区域为空或溢出，或 staging 创建/提交/等待/映射失败。
pub(crate) fn readback_image_region(
    ctx: &Context,
    image: vk::Image,
    aspect: vk::ImageAspectFlags,
    layout: vk::ImageLayout,
    offset: vk::Offset2D,
    extent: vk::Extent2D,
    bytes_per_texel: u64,
) -> Result<Vec<u8>> {
    if image == vk::Image::null() {
        return Err(VulkanError::Init("图像回读源句柄为空".to_owned()));
    }
    validate_readback_layout(layout)?;
    if offset.x < 0 || offset.y < 0 {
        return Err(VulkanError::Init("图像回读区域偏移不得为负".to_owned()));
    }
    let len = image_region_len(extent, bytes_per_texel)?;
    let mut bytes = vec![0u8; len];
    unsafe {
        let readback = OneShotReadback::begin(ctx, len as u64)?;
        ImageBarrier::transition(
            image,
            aspect,
            (layout, vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
            (
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::TRANSFER,
            ),
            (
                vk::AccessFlags::MEMORY_WRITE,
                vk::AccessFlags::TRANSFER_READ,
            ),
        )
        .record(&ctx.device, readback.cb);
        let region = vk::BufferImageCopy::default()
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(aspect)
                    .layer_count(1),
            )
            .image_offset(vk::Offset3D {
                x: offset.x,
                y: offset.y,
                z: 0,
            })
            .image_extent(vk::Extent3D {
                width: extent.width,
                height: extent.height,
                depth: 1,
            });
        ctx.device.cmd_copy_image_to_buffer(
            readback.cb,
            image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            readback.staging,
            std::slice::from_ref(&region),
        );
        ImageBarrier::transition(
            image,
            aspect,
            (vk::ImageLayout::TRANSFER_SRC_OPTIMAL, layout),
            (
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::ALL_COMMANDS,
            ),
            (
                vk::AccessFlags::TRANSFER_READ,
                vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
            ),
        )
        .record(&ctx.device, readback.cb);
        readback.finish_and_read(ctx, &mut bytes)?;
    }
    Ok(bytes)
}

fn image_region_len(extent: vk::Extent2D, bytes_per_texel: u64) -> Result<usize> {
    if extent.width == 0 || extent.height == 0 || bytes_per_texel == 0 {
        return Err(VulkanError::Init(
            "图像回读区域与像素字节数不得为零".to_owned(),
        ));
    }
    u64::from(extent.width)
        .checked_mul(u64::from(extent.height))
        .and_then(|n| n.checked_mul(bytes_per_texel))
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| VulkanError::Init("图像回读区域字节数溢出".to_owned()))
}

/// 一次性诊断回读资源：复用 `GpuBuffer(Readback)` + [`OneShotCmd`]。
/// 调用方在 [`Self::begin`] 与 [`Self::finish_and_read`] 之间往 `cb` 录"拷进 `staging`"的命令；
/// 全部资源由字段 `Drop` 自动回收，成败路径零泄漏。
pub(crate) struct OneShotReadback<'a> {
    staging_buf: GpuBuffer,
    cmd: OneShotCmd<'a>,
    byte_size: u64,
    pub(crate) staging: vk::Buffer,
    pub(crate) cb: vk::CommandBuffer,
}

impl<'a> OneShotReadback<'a> {
    /// 建 `Readback` staging + 命令池 + fence，并以 `ONE_TIME_SUBMIT` 开录 `cb`。
    ///
    /// # Safety
    /// `ctx.device` 合法且寿命覆盖返回值。
    pub(crate) unsafe fn begin(ctx: &'a Context, byte_size: u64) -> Result<Self> {
        if byte_size == 0 {
            return Err(VulkanError::Init(
                "OneShotReadback 分配字节数不得为零".to_owned(),
            ));
        }
        let staging_buf = GpuBuffer::create(
            &ctx.device,
            ctx.memory_contract(),
            byte_size,
            BufferRole::Readback,
        )?;
        let cmd = unsafe { OneShotCmd::begin(ctx)? };
        let staging = staging_buf.buffer().raw();
        let cb = cmd.cb;
        Ok(Self {
            staging_buf,
            cmd,
            byte_size,
            staging,
            cb,
        })
    }

    /// 收尾录制 → 提交 → 等 fence → 按 `byte_size` 边界校验后经 `GpuBuffer::read` 拷出
    /// `out.len()` 字节（非 coherent 内存自动按 atom 对齐 invalidate）。
    ///
    /// # Safety
    /// `cb` 已由 [`Self::begin`] 开录，录入命令引用的资源在等待返回前有效。
    pub(crate) unsafe fn finish_and_read(mut self, ctx: &Context, out: &mut [u8]) -> Result<()> {
        if out.len() as u64 > self.byte_size {
            return Err(VulkanError::Capacity(format!(
                "OneShotReadback 读回长度 {}B 超出 staging 容量 {}B",
                out.len(),
                self.byte_size
            )));
        }
        unsafe {
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::TRANSFER_WRITE,
                dst_stage: vk::PipelineStageFlags::HOST,
                dst_access: vk::AccessFlags::HOST_READ,
            }
            .record(&ctx.device, self.cmd.cb);
            self.cmd.submit_and_wait(ctx)?;
        }
        self.staging_buf.read(0, out)
    }
}

#[cfg(test)]
mod tests {
    use ash::vk::Handle;

    use super::*;

    #[test]
    fn image_region_size_is_tightly_packed_and_checked() {
        assert_eq!(
            image_region_len(
                vk::Extent2D {
                    width: 3,
                    height: 3
                },
                4
            )
            .unwrap(),
            36
        );
        assert_eq!(
            image_region_len(
                vk::Extent2D {
                    width: 1,
                    height: 1
                },
                8
            )
            .unwrap(),
            8
        );
        assert!(image_region_len(
            vk::Extent2D {
                width: 0,
                height: 3
            },
            4
        )
        .is_err());
        assert!(image_region_len(
            vk::Extent2D {
                width: 3,
                height: 3
            },
            0
        )
        .is_err());
        assert!(image_region_len(
            vk::Extent2D {
                width: u32::MAX,
                height: u32::MAX
            },
            8
        )
        .is_err());
    }

    #[test]
    fn readback_and_fill_guards_reject_invalid_inputs() {
        let valid_buf = vk::Buffer::from_raw(1);
        assert!(validate_buffer_readback(BufferHandle::new(vk::Buffer::null()), 0, 16).is_err());
        assert!(validate_buffer_readback(BufferHandle::new(valid_buf), 0, 0).is_err());
        assert!(validate_buffer_readback(BufferHandle::new(valid_buf), u64::MAX, 4).is_err());
        assert!(validate_buffer_readback(BufferHandle::new(valid_buf), 16, 64).is_ok());

        assert!(validate_fill_range(vk::Buffer::null(), 0, vk::WHOLE_SIZE).is_err());
        assert!(validate_fill_range(valid_buf, 2, 16).is_err());
        assert!(validate_fill_range(valid_buf, 0, 0).is_err());
        assert!(validate_fill_range(valid_buf, 0, 6).is_err());
        assert!(validate_fill_range(valid_buf, 4, 16).is_ok());
        assert!(validate_fill_range(valid_buf, 0, vk::WHOLE_SIZE).is_ok());

        assert!(validate_readback_layout(vk::ImageLayout::UNDEFINED).is_err());
        assert!(validate_readback_layout(vk::ImageLayout::PREINITIALIZED).is_err());
        assert!(validate_readback_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL).is_ok());
        assert!(validate_readback_layout(vk::ImageLayout::GENERAL).is_ok());
    }
}
