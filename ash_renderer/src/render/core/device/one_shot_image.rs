//! 一次性图像初始化设施：把一批 `UNDEFINED` 图像合并到单次 [`OneShotCmd`] 提交里完成
//! 布局迁移与可选清零（`vkCmdClearColorImage`），并补齐收尾同步屏障。
//!
//! 适用场景：渲染目标初建/resize 后的一次性清零与就位（SSAO/SSR/GI 历史图与 dummy），
//! 消除各模块各自复制瞬态命令池、清零与漏收尾屏障的样板。

use ash::vk;

use crate::common::error::{Result, VulkanError};

use super::context::Context;
use super::one_shot_readback::OneShotCmd;

/// 单张待初始化图像的描述（从 `UNDEFINED` 迁至 `target_layout`，可选清色）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ImageInitOp {
    pub image: vk::Image,
    pub aspect: vk::ImageAspectFlags,
    pub target_layout: vk::ImageLayout,
    pub clear_color: Option<[f32; 4]>,
    pub base_mip: u32,
    pub level_count: u32,
    pub base_layer: u32,
    pub layer_count: u32,
}

impl ImageInitOp {
    /// 单层 mip0/layer0 颜色图像初始化描述（默认不清色，可用 [`Self::with_clear`] 附加清零）。
    #[must_use]
    pub(crate) fn color(image: vk::Image, target_layout: vk::ImageLayout) -> Self {
        Self {
            image,
            aspect: vk::ImageAspectFlags::COLOR,
            target_layout,
            clear_color: None,
            base_mip: 0,
            level_count: 1,
            base_layer: 0,
            layer_count: 1,
        }
    }

    /// 附加清色值（要求图像创建时带 `TRANSFER_DST` 用途）。
    #[must_use]
    pub(crate) fn with_clear(mut self, rgba: [f32; 4]) -> Self {
        self.clear_color = Some(rgba);
        self
    }

    fn range(&self) -> vk::ImageSubresourceRange {
        vk::ImageSubresourceRange::default()
            .aspect_mask(self.aspect)
            .base_mip_level(self.base_mip)
            .level_count(self.level_count)
            .base_array_layer(self.base_layer)
            .layer_count(self.layer_count)
    }
}

fn validate_image_init_op(op: &ImageInitOp) -> Result<()> {
    if op.image == vk::Image::null() {
        return Err(VulkanError::Init("ImageInitOp 图像句柄为空".to_owned()));
    }
    if matches!(
        op.target_layout,
        vk::ImageLayout::UNDEFINED | vk::ImageLayout::PREINITIALIZED
    ) {
        return Err(VulkanError::Init(format!(
            "ImageInitOp 目标布局非法：{:?}",
            op.target_layout
        )));
    }
    if op.level_count == 0 || op.layer_count == 0 {
        return Err(VulkanError::Init(format!(
            "ImageInitOp 子资源范围不能为空（levels={} layers={}）",
            op.level_count, op.layer_count
        )));
    }
    if op.clear_color.is_some() && op.aspect != vk::ImageAspectFlags::COLOR {
        return Err(VulkanError::Init(
            "ImageInitOp::clear_color 仅支持 COLOR aspect".to_owned(),
        ));
    }
    Ok(())
}

/// 目标布局对应的收尾访问掩码与阶段掩码，确保初始化写入/布局变换对下游渲染与计算可见。
fn target_sync_for_layout(
    layout: vk::ImageLayout,
) -> (vk::PipelineStageFlags, vk::AccessFlags) {
    match layout {
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL | vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL => (
            vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::COMPUTE_SHADER,
            vk::AccessFlags::SHADER_READ,
        ),
        vk::ImageLayout::GENERAL => (
            vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::COMPUTE_SHADER,
            vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
        ),
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL => (
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
        ),
        vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL => (
            vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
            vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
                | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
        ),
        _ => (
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
        ),
    }
}

/// 单次提交完成整批 `UNDEFINED` 图像的布局迁移与可选清零，末尾附全量收尾屏障并等 fence。
///
/// # Errors
/// 任一 `ImageInitOp` 参数非法，或命令池/提交/等待失败。
pub(crate) fn init_images_from_undefined(ctx: &Context, ops: &[ImageInitOp]) -> Result<()> {
    if ops.is_empty() {
        return Ok(());
    }
    for op in ops {
        validate_image_init_op(op)?;
    }
    let device = &ctx.device;
    unsafe {
        let cmd = OneShotCmd::begin(ctx)?;
        // 第一段：需要清零的先转 TRANSFER_DST；不清零的留在末段一并转入目标布局
        let to_clear: Vec<vk::ImageMemoryBarrier> = ops
            .iter()
            .filter(|op| op.clear_color.is_some())
            .map(|op| {
                vk::ImageMemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::empty())
                    .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .old_layout(vk::ImageLayout::UNDEFINED)
                    .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(op.image)
                    .subresource_range(op.range())
            })
            .collect();
        if !to_clear.is_empty() {
            device.cmd_pipeline_barrier(
                cmd.cb,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &to_clear,
            );
            for op in ops {
                if let Some(rgba) = op.clear_color {
                    let clear = vk::ClearColorValue { float32: rgba };
                    device.cmd_clear_color_image(
                        cmd.cb,
                        op.image,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        &clear,
                        std::slice::from_ref(&op.range()),
                    );
                }
            }
        }
        // 第二段：所有图像统一转入目标布局，并聚合下游阶段掩码（清零图像建立 TRANSFER_WRITE 可见性）
        let mut src_stage = vk::PipelineStageFlags::TOP_OF_PIPE;
        let mut dst_stage = vk::PipelineStageFlags::empty();
        let mut final_barriers = Vec::with_capacity(ops.len());
        for op in ops {
            let (op_dst_stage, op_dst_access) = target_sync_for_layout(op.target_layout);
            dst_stage |= op_dst_stage;
            let (old_layout, src_access) = if op.clear_color.is_some() {
                src_stage |= vk::PipelineStageFlags::TRANSFER;
                (
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::AccessFlags::TRANSFER_WRITE,
                )
            } else {
                (vk::ImageLayout::UNDEFINED, vk::AccessFlags::empty())
            };
            final_barriers.push(
                vk::ImageMemoryBarrier::default()
                    .src_access_mask(src_access)
                    .dst_access_mask(op_dst_access)
                    .old_layout(old_layout)
                    .new_layout(op.target_layout)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(op.image)
                    .subresource_range(op.range()),
            );
        }
        device.cmd_pipeline_barrier(
            cmd.cb,
            src_stage,
            dst_stage,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &final_barriers,
        );
        cmd.submit_and_wait(ctx)
    }
}

#[cfg(test)]
mod tests {
    use ash::vk::Handle;

    use super::*;

    #[test]
    fn image_init_op_validation_rejects_invalid_inputs() {
        let img = vk::Image::from_raw(7);
        assert!(validate_image_init_op(&ImageInitOp::color(
            vk::Image::null(),
            vk::ImageLayout::GENERAL
        ))
        .is_err());
        assert!(validate_image_init_op(&ImageInitOp::color(
            img,
            vk::ImageLayout::UNDEFINED
        ))
        .is_err());
        assert!(validate_image_init_op(&ImageInitOp {
            level_count: 0,
            ..ImageInitOp::color(img, vk::ImageLayout::GENERAL)
        })
        .is_err());
        assert!(validate_image_init_op(&ImageInitOp {
            aspect: vk::ImageAspectFlags::DEPTH,
            ..ImageInitOp::color(img, vk::ImageLayout::GENERAL).with_clear([0.0; 4])
        })
        .is_err());
        assert!(validate_image_init_op(
            &ImageInitOp::color(img, vk::ImageLayout::GENERAL).with_clear([1.0; 4])
        )
        .is_ok());
    }

    #[test]
    fn target_sync_covers_compute_and_fragment_for_general() {
        let (stage, access) = target_sync_for_layout(vk::ImageLayout::GENERAL);
        assert!(stage.contains(vk::PipelineStageFlags::COMPUTE_SHADER));
        assert!(stage.contains(vk::PipelineStageFlags::FRAGMENT_SHADER));
        assert!(access.contains(vk::AccessFlags::SHADER_READ));
        assert!(access.contains(vk::AccessFlags::SHADER_WRITE));
    }
}
