//! 颜色校验采样 compute 录制束：清零 bins → RMW 屏障 → 抽样 dispatch → TransferRead 收尾。

use ash::{vk, Device};

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::device::barrier::MemoryBarrierDesc;
use ash_render_core::core::device::buffer::BufferHandle;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff};

use super::super::config::{
    color_scope_groups, COLOR_SCOPE_BINS_BYTES, COLOR_SCOPE_PUSH_BYTES,
};

/// 采样 dispatch 的录制输入。
#[derive(Clone, Copy)]
pub(crate) struct ColorScopeDraw {
    handles: ComputeHandles,
    set: DescSet,
    groups: (u32, u32),
    frame_index: u32,
    ev: f32,
    bins: BufferHandle,
}

impl ColorScopeDraw {
    #[must_use]
    pub(crate) fn new(
        handles: ComputeHandles,
        set: DescSet,
        extent: vk::Extent2D,
        frame_index: u32,
        ev: f32,
        bins: BufferHandle,
    ) -> Self {
        Self {
            handles,
            set,
            groups: color_scope_groups(extent),
            frame_index,
            ev,
            bins,
        }
    }

    /// 清零 bins → RMW 屏障 → 采样 dispatch → TransferRead 屏障（供 8 Hz 主机拷贝）。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        let mut push = [0u8; COLOR_SCOPE_PUSH_BYTES as usize];
        push[..4].copy_from_slice(&self.frame_index.to_le_bytes());
        push[4..8].copy_from_slice(&self.ev.to_le_bytes());
        unsafe {
            device.cmd_fill_buffer(cb, self.bins.raw(), 0, COLOR_SCOPE_BINS_BYTES, 0);
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::TRANSFER_WRITE,
                dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER,
                dst_access: vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
            }
            .record(device, cb);
            self.handles.record_grid(
                device,
                cb,
                &[self.set],
                &push,
                self.groups,
                Handoff::TransferRead,
            );
        }
    }
}
