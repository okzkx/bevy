use ash::vk;

use crate::common::error::Result;
use crate::render::core::device::barrier::ImageBarrier;
use crate::render::Context;

use super::ray_tracing_targets::RayTracingTargets;

/// 调试图 → RGBA16F 原始字节（BRP `ray_tracing_dump` 用）：一次性命令缓冲拷贝回宿主。
/// 帧内容 = 该帧槽上一次提交的调试图（两帧内新鲜）。
///
/// # Errors
/// 一次性回读资源创建/提交/等待失败。
pub fn readback_debug_image(
    ctx: &Context,
    targets: &RayTracingTargets,
    slot: usize,
) -> Result<Vec<u8>> {
    use crate::render::core::device::barrier::MemoryBarrierDesc;
    use crate::render::core::device::one_shot_readback::OneShotReadback;

    let extent = targets.extent();
    let byte_size = u64::from(extent.width) * u64::from(extent.height) * 8; // RGBA16F = 8B/px
    let mut out = vec![0u8; byte_size as usize];
    let device = &ctx.device;
    let image = targets.debug_image(slot).image();
    unsafe {
        let readback = OneShotReadback::begin(ctx, byte_size)?;
        // 前序 compute 写 → 拷贝读（跨提交的全局内存依赖）
        MemoryBarrierDesc {
            src_stage: vk::PipelineStageFlags::ALL_COMMANDS,
            src_access: vk::AccessFlags::MEMORY_WRITE,
            dst_stage: vk::PipelineStageFlags::TRANSFER,
            dst_access: vk::AccessFlags::TRANSFER_READ,
        }
        .record(device, readback.cb);
        ImageBarrier::transition(
            image,
            vk::ImageAspectFlags::COLOR,
            (
                vk::ImageLayout::GENERAL,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            ),
            (
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::TRANSFER,
            ),
            (
                vk::AccessFlags::SHADER_WRITE,
                vk::AccessFlags::TRANSFER_READ,
            ),
        )
        .record(device, readback.cb);
        let region = vk::BufferImageCopy::default()
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .mip_level(0)
                    .base_array_layer(0)
                    .layer_count(1),
            )
            .image_extent(vk::Extent3D {
                width: extent.width,
                height: extent.height,
                depth: 1,
            });
        device.cmd_copy_image_to_buffer(
            readback.cb,
            image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            readback.staging,
            std::slice::from_ref(&region),
        );
        readback.finish_and_read(ctx, &mut out)?;
    }
    Ok(out)
}
