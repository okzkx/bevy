//! IBL 图像诊断回读：环境 cubemap 单级 6 面单次批量读回与 DFG LUT 读回。

use ash::vk;

use ash_common::bytes::half_to_f32;
use ash_render_core::error::Result;
use ash_render_core::core::device::barrier::ImageBarrier;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::device::one_shot_readback::{readback_image_region, OneShotReadback};

use super::targets::{CUBE_LAYERS, DFG_LUT_SIZE, IBL_CUBE_SIZE};

/// RGBA16F 单像素字节数（4 × f16）。
const RGBA16F_TEXEL_BYTES: u64 = 8;

/// 读回环境 cubemap 的某一级（六面，原始 RGBA16F → f32，行主序）。
///
/// 6 个面合并为单次 `array_layer_count = 6` 拷贝 + 单次 fence 等待（避免 6 次串行提交）。
///
/// # Errors
/// 一次性 staging / 命令池 / 提交 / 映射失败。
pub(crate) fn readback_cube(ctx: &Context, cube_image: vk::Image, mip: u32) -> Result<Vec<Vec<f32>>> {
    let size = (IBL_CUBE_SIZE >> mip).max(1);
    let face_bytes = u64::from(size) * u64::from(size) * RGBA16F_TEXEL_BYTES;
    let total_bytes = face_bytes * u64::from(CUBE_LAYERS);
    let mut bytes = vec![0u8; total_bytes as usize];
    unsafe {
        let readback = OneShotReadback::begin(ctx, total_bytes)?;
        // 采样态 → TRANSFER_SRC → 回采样态（调用时机 = BRP，已由 initialized 守卫确认非 UNDEFINED）
        ImageBarrier::transition(
            cube_image,
            vk::ImageAspectFlags::COLOR,
            (
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            ),
            (
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::TRANSFER,
            ),
            (
                vk::AccessFlags::MEMORY_WRITE,
                vk::AccessFlags::TRANSFER_READ,
            ),
        )
        .with_range(mip, 1, 0, CUBE_LAYERS)
        .record(&ctx.device, readback.cb);
        let region = vk::BufferImageCopy::default()
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .mip_level(mip)
                    .base_array_layer(0)
                    .layer_count(CUBE_LAYERS),
            )
            .image_extent(vk::Extent3D {
                width: size,
                height: size,
                depth: 1,
            });
        ctx.device.cmd_copy_image_to_buffer(
            readback.cb,
            cube_image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            readback.staging,
            std::slice::from_ref(&region),
        );
        ImageBarrier::transition(
            cube_image,
            vk::ImageAspectFlags::COLOR,
            (
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            ),
            (
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::COMPUTE_SHADER | vk::PipelineStageFlags::FRAGMENT_SHADER,
            ),
            (vk::AccessFlags::TRANSFER_READ, vk::AccessFlags::SHADER_READ),
        )
        .with_range(mip, 1, 0, CUBE_LAYERS)
        .record(&ctx.device, readback.cb);
        readback.finish_and_read(ctx, &mut bytes)?;
    }
    Ok(bytes
        .chunks_exact(face_bytes as usize)
        .map(|face| {
            face.as_chunks::<2>()
                .0
                .iter()
                .map(|w| half_to_f32(u16::from_le_bytes(*w)))
                .collect()
        })
        .collect())
}

/// 读回 DFG LUT（RGBA16F → f32，行主序，x = NoV、y = p），复用公共 `readback_image_region`。
///
/// # Errors
/// 一次性 staging / 命令池 / 提交 / 映射失败。
pub(crate) fn readback_dfg(ctx: &Context, dfg_image: vk::Image) -> Result<Vec<f32>> {
    let bytes = readback_image_region(
        ctx,
        dfg_image,
        vk::ImageAspectFlags::COLOR,
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        vk::Offset2D { x: 0, y: 0 },
        vk::Extent2D {
            width: DFG_LUT_SIZE,
            height: DFG_LUT_SIZE,
        },
        RGBA16F_TEXEL_BYTES,
    )?;
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|w| half_to_f32(u16::from_le_bytes(*w)))
        .collect())
}
