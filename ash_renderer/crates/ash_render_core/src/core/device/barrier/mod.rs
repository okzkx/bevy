//! 屏障录制助手：图像布局转换（`image_barrier`）与全局内存依赖（`memory_barrier`）。
//! 用哪个阶段、访问、布局由调用方传入，屏障语义说明写在调用处。

mod image_barrier;
mod memory_barrier;

pub use image_barrier::ImageBarrier;
pub use memory_barrier::MemoryBarrierDesc;

#[cfg(test)]
mod tests {
    use ash::vk;

    use super::image_barrier::merge_barrier_stages;
    use super::{ImageBarrier, MemoryBarrierDesc};

    #[test]
    fn record_with_memory_merges_memory_stage_masks() {
        let img = ImageBarrier::depth_read_only_to_attachment(vk::Image::null());
        assert!(!img
            .src_stage
            .contains(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT));
        assert!(!img
            .dst_stage
            .contains(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT));

        let mem = MemoryBarrierDesc {
            src_stage: vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            src_access: vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER,
            dst_access: vk::AccessFlags::SHADER_READ,
        };
        let (src, dst) = merge_barrier_stages(img.src_stage, img.dst_stage, &[mem]);
        assert!(src.contains(vk::PipelineStageFlags::FRAGMENT_SHADER));
        assert!(src.contains(vk::PipelineStageFlags::COMPUTE_SHADER));
        assert!(src.contains(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT));
        assert!(dst.contains(vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS));
        assert!(dst.contains(vk::PipelineStageFlags::COMPUTE_SHADER));
    }
}
