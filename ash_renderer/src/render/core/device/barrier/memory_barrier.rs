//! 全局内存依赖屏障（`vk::MemoryBarrier`）：不迁移布局、不指定资源，纯保证
//! "src 的写在 dst 的读前可见"。buffer 没有 layout，填缓冲后的可见性依赖走这条。

use std::slice;

use ash::{vk, Device};

/// 一条全局内存依赖屏障。每条单独录成一次 `vkCmdPipelineBarrier`，或随 [`super::ImageBarrier::record_with_memory`] 合并提交。
#[derive(Clone, Copy)]
pub(crate) struct MemoryBarrierDesc {
    pub src_stage: vk::PipelineStageFlags,
    pub src_access: vk::AccessFlags,
    pub dst_stage: vk::PipelineStageFlags,
    pub dst_access: vk::AccessFlags,
}

impl MemoryBarrierDesc {
    /// 供图像屏障合成录制用：只取 access 掩码，阶段掩码由 [`super::merge_barrier_stages`] 并入。
    pub(super) fn vk_barrier(self) -> vk::MemoryBarrier<'static> {
        vk::MemoryBarrier::default()
            .src_access_mask(self.src_access)
            .dst_access_mask(self.dst_access)
    }

    /// # Safety
    /// `cb` 处于录制状态，传入句柄在命令执行完前有效。
    pub(crate) unsafe fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        let barrier = self.vk_barrier();
        unsafe {
            device.cmd_pipeline_barrier(
                cb,
                self.src_stage,
                self.dst_stage,
                vk::DependencyFlags::empty(),
                slice::from_ref(&barrier),
                &[],
                &[],
            );
        }
    }
}
