//! 图像布局转换屏障与阶段掩码聚合。

use std::slice;

use ash::{vk, Device};

use super::memory_barrier::MemoryBarrierDesc;

/// 一条图像布局屏障，默认只作用于第 0 层 mip、第 0 层 layer（[`Self::with_range`] 可扩到
/// 多 mip/多层的子资源范围，cube 的全子资源迁移就要它）。
#[derive(Clone, Copy)]
pub struct ImageBarrier {
    pub image: vk::Image,
    pub aspect: vk::ImageAspectFlags,
    pub old_layout: vk::ImageLayout,
    pub new_layout: vk::ImageLayout,
    pub src_stage: vk::PipelineStageFlags,
    pub src_access: vk::AccessFlags,
    pub dst_stage: vk::PipelineStageFlags,
    pub dst_access: vk::AccessFlags,
    pub base_mip: u32,
    pub level_count: u32,
    pub base_layer: u32,
    pub layer_count: u32,
}

impl ImageBarrier {
    /// 通用布局迁移：四元组由调用方给（阶段/访问成对，布局成对），子资源范围取默认
    /// （mip0 / layer0），要跨 mip/层再用 [`Self::with_range`] 覆盖。
    pub fn transition(
        image: vk::Image,
        aspect: vk::ImageAspectFlags,
        layouts: (vk::ImageLayout, vk::ImageLayout),
        stages: (vk::PipelineStageFlags, vk::PipelineStageFlags),
        access: (vk::AccessFlags, vk::AccessFlags),
    ) -> Self {
        Self {
            image,
            aspect,
            old_layout: layouts.0,
            new_layout: layouts.1,
            src_stage: stages.0,
            src_access: access.0,
            dst_stage: stages.1,
            dst_access: access.1,
            base_mip: 0,
            level_count: 1,
            base_layer: 0,
            layer_count: 1,
        }
    }

    /// 覆盖子资源范围（cube 的全子资源 = `(0, mips, 0, 6)`）。
    pub fn with_range(
        mut self,
        base_mip: u32,
        level_count: u32,
        base_layer: u32,
        layer_count: u32,
    ) -> Self {
        self.base_mip = base_mip;
        self.level_count = level_count;
        self.base_layer = base_layer;
        self.layer_count = layer_count;
        self
    }

    /// 丢弃旧内容、转成颜色附件准备写入。只等 `src_stage` 执行完，不需要让旧内容可见。
    pub fn discard_to_color(image: vk::Image, src_stage: vk::PipelineStageFlags) -> Self {
        Self {
            image,
            aspect: vk::ImageAspectFlags::COLOR,
            old_layout: vk::ImageLayout::UNDEFINED,
            new_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            src_stage,
            src_access: vk::AccessFlags::empty(),
            dst_stage: vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            dst_access: vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            base_mip: 0,
            level_count: 1,
            base_layer: 0,
            layer_count: 1,
        }
    }

    /// 颜色附件写完，转成片元/计算着色器可采样。
    ///
    /// `dst_stage` 覆盖片元与计算两段：HDR 转只读之后，自动曝光测光 compute 会立刻采样它。
    pub fn color_to_sampled(image: vk::Image) -> Self {
        Self {
            image,
            aspect: vk::ImageAspectFlags::COLOR,
            old_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            new_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            src_stage: vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            src_access: vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            dst_stage: vk::PipelineStageFlags::FRAGMENT_SHADER
                | vk::PipelineStageFlags::COMPUTE_SHADER,
            dst_access: vk::AccessFlags::SHADER_READ,
            base_mip: 0,
            level_count: 1,
            base_layer: 0,
            layer_count: 1,
        }
    }

    /// 丢弃旧内容、转成深度附件准备写入。`src_stage` 由调用方给：本帧槽深度等上轮
    /// fence 耗尽取 EARLY|LATE_FRAGMENT_TESTS，跨帧共享的 shadow 图取 FRAGMENT_SHADER（WAR）。
    pub fn discard_to_depth_attachment(
        image: vk::Image,
        src_stage: vk::PipelineStageFlags,
    ) -> Self {
        Self {
            image,
            aspect: vk::ImageAspectFlags::DEPTH,
            old_layout: vk::ImageLayout::UNDEFINED,
            new_layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
            src_stage,
            src_access: vk::AccessFlags::empty(),
            dst_stage: vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
            dst_access: vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
            base_mip: 0,
            level_count: 1,
            base_layer: 0,
            layer_count: 1,
        }
    }

    /// 深度附件写完，转成"片元着色器可采样"（SHADER_READ_ONLY）。
    ///
    /// src 覆盖 `EARLY | LATE_FRAGMENT_TESTS`（无 FS 的 depth-only 管线写深度发生在 EARLY）。
    pub fn depth_attachment_to_sampled(image: vk::Image) -> Self {
        Self {
            image,
            aspect: vk::ImageAspectFlags::DEPTH,
            old_layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
            new_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            src_stage: vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
            src_access: vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
            dst_stage: vk::PipelineStageFlags::FRAGMENT_SHADER,
            dst_access: vk::AccessFlags::SHADER_READ,
            base_mip: 0,
            level_count: 1,
            base_layer: 0,
            layer_count: 1,
        }
    }

    /// 深度附件转只读（DEPTH_READ_ONLY），供片元（合成采样）与 compute（Hi-Z 归约）读。
    pub fn depth_attachment_to_read_only(image: vk::Image) -> Self {
        Self {
            image,
            aspect: vk::ImageAspectFlags::DEPTH,
            old_layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
            new_layout: vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL,
            src_stage: vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
            src_access: vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
            dst_stage: vk::PipelineStageFlags::FRAGMENT_SHADER
                | vk::PipelineStageFlags::COMPUTE_SHADER,
            dst_access: vk::AccessFlags::SHADER_READ,
            base_mip: 0,
            level_count: 1,
            base_layer: 0,
            layer_count: 1,
        }
    }

    /// 深度只读转回附件（透明层 LOAD 测深）。src 覆盖 `FRAGMENT_SHADER`（合成采样）、
    /// `COMPUTE_SHADER`（SCGI/SSAO/SSR 计算采样）与 `LATE_FRAGMENT_TESTS`（前序深度写入完成）；
    /// 附带颜色内存依赖由 `record_with_memory` 自动并入对应 `MemoryBarrierDesc` 的阶段掩码。
    pub fn depth_read_only_to_attachment(image: vk::Image) -> Self {
        Self {
            image,
            aspect: vk::ImageAspectFlags::DEPTH,
            old_layout: vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL,
            new_layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
            src_stage: vk::PipelineStageFlags::FRAGMENT_SHADER
                | vk::PipelineStageFlags::COMPUTE_SHADER
                | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
            src_access: vk::AccessFlags::SHADER_READ
                | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
            dst_stage: vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
            dst_access: vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ,
            base_mip: 0,
            level_count: 1,
            base_layer: 0,
            layer_count: 1,
        }
    }

    fn vk_barrier(&self) -> vk::ImageMemoryBarrier<'static> {
        vk::ImageMemoryBarrier::default()
            .old_layout(self.old_layout)
            .new_layout(self.new_layout)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(self.image)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(self.aspect)
                    .base_mip_level(self.base_mip)
                    .level_count(self.level_count)
                    .base_array_layer(self.base_layer)
                    .layer_count(self.layer_count),
            )
            .src_access_mask(self.src_access)
            .dst_access_mask(self.dst_access)
    }

    /// 录一条图像屏障。
    ///
    /// # Safety
    /// `cb` 处于录制状态，传入句柄在命令执行完前有效。
    pub unsafe fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe { self.record_with_memory(device, cb, &[]) };
    }

    /// 将多条独立图像屏障合批为单次 `vkCmdPipelineBarrier` 录出：按位并集聚合阶段掩码，
    /// 最多 8 条走栈数组零堆分配。仅适用于彼此无先后依赖的独立图像或子资源。
    ///
    /// # Safety
    /// `cb` 处于录制状态，全部传入图像句柄在命令执行完前有效。
    pub unsafe fn record_batch(device: &Device, cb: vk::CommandBuffer, barriers: &[Self]) {
        if barriers.is_empty() {
            return;
        }
        let (src_stage, dst_stage) = merge_image_barrier_stages(barriers);
        const STACK_CAP: usize = 8;
        if barriers.len() <= STACK_CAP {
            let mut stack = [vk::ImageMemoryBarrier::default(); STACK_CAP];
            for (dst, desc) in stack.iter_mut().zip(barriers.iter()) {
                *dst = desc.vk_barrier();
            }
            unsafe {
                device.cmd_pipeline_barrier(
                    cb,
                    src_stage,
                    dst_stage,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &stack[..barriers.len()],
                );
            }
        } else {
            let heap: Vec<vk::ImageMemoryBarrier<'_>> =
                barriers.iter().map(Self::vk_barrier).collect();
            unsafe {
                device.cmd_pipeline_barrier(
                    cb,
                    src_stage,
                    dst_stage,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &heap,
                );
            }
        }
    }

    /// 图像屏障和全局内存依赖合成一次 `vkCmdPipelineBarrier` 录出：自动聚合本条图像屏障与
    /// 全部 `memory` 项的 `src_stage`/`dst_stage` 掩码，最多 8 条内存屏障走栈数组零堆分配。
    ///
    /// # Safety
    /// `cb` 处于录制状态，传入句柄在命令执行完前有效。
    pub unsafe fn record_with_memory(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        memory: &[MemoryBarrierDesc],
    ) {
        let (src_stage, dst_stage) = merge_barrier_stages(self.src_stage, self.dst_stage, memory);
        let barrier = self.vk_barrier();
        const STACK_CAP: usize = 8;
        if memory.len() <= STACK_CAP {
            let mut stack = [vk::MemoryBarrier::default(); STACK_CAP];
            for (dst, desc) in stack.iter_mut().zip(memory.iter()) {
                *dst = desc.vk_barrier();
            }
            unsafe {
                device.cmd_pipeline_barrier(
                    cb,
                    src_stage,
                    dst_stage,
                    vk::DependencyFlags::empty(),
                    &stack[..memory.len()],
                    &[],
                    slice::from_ref(&barrier),
                );
            }
        } else {
            let heap: Vec<vk::MemoryBarrier> = memory.iter().map(|d| d.vk_barrier()).collect();
            unsafe {
                device.cmd_pipeline_barrier(
                    cb,
                    src_stage,
                    dst_stage,
                    vk::DependencyFlags::empty(),
                    &heap,
                    &[],
                    slice::from_ref(&barrier),
                );
            }
        }
    }
}

/// 聚合多条图像屏障的 `(src_stage, dst_stage)` 掩码（按位并集）。
pub fn merge_image_barrier_stages(
    barriers: &[ImageBarrier],
) -> (vk::PipelineStageFlags, vk::PipelineStageFlags) {
    let mut src_stage = vk::PipelineStageFlags::empty();
    let mut dst_stage = vk::PipelineStageFlags::empty();
    for desc in barriers {
        src_stage |= desc.src_stage;
        dst_stage |= desc.dst_stage;
    }
    (src_stage, dst_stage)
}

/// 聚合图像屏障与若干全局内存屏障的 `(src_stage, dst_stage)` 掩码（按位并集）。
pub fn merge_barrier_stages(
    mut src_stage: vk::PipelineStageFlags,
    mut dst_stage: vk::PipelineStageFlags,
    memory: &[MemoryBarrierDesc],
) -> (vk::PipelineStageFlags, vk::PipelineStageFlags) {
    for desc in memory {
        src_stage |= desc.src_stage;
        dst_stage |= desc.dst_stage;
    }
    (src_stage, dst_stage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_image_stages_union_color_and_depth_barriers() {
        let barriers = [
            ImageBarrier::discard_to_color(
                vk::Image::null(),
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            ),
            ImageBarrier::discard_to_depth_attachment(
                vk::Image::null(),
                vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                    | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
            ),
        ];
        let (src, dst) = merge_image_barrier_stages(&barriers);
        let expected = vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
            | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
            | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS;
        assert_eq!(src, expected);
        assert_eq!(dst, expected);
    }

    #[test]
    fn gbuffer_exit_batch_unions_color_and_depth_write_to_shader_read() {
        let exit = [
            ImageBarrier::color_to_sampled(vk::Image::null()),
            ImageBarrier::depth_attachment_to_read_only(vk::Image::null()),
        ];
        let (src, dst) = merge_image_barrier_stages(&exit);
        assert_eq!(
            src,
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS
        );
        assert_eq!(
            dst,
            vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::COMPUTE_SHADER
        );
    }
}
