//! 颜色校验采样 compute 录制束：清零 bins → 抽样 dispatch → 异步拷入主机回读环。

use ash::{vk, Device};

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::device::barrier::MemoryBarrierDesc;
use ash_render_core::core::device::buffer::BufferHandle;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff};

use super::super::config::{
    color_scope_groups, COLOR_SCOPE_BINS_BYTES, COLOR_SCOPE_PUSH_BYTES,
};

/// 颜色校验采样推送参数（帧号 + 线性域校色 EV 与白平衡增益）。
#[derive(Clone, Copy)]
pub(crate) struct ColorScopePushParams {
    pub frame_index: u32,
    pub ev: f32,
    pub wb: [f32; 3],
}

/// 采样 dispatch 与异步回读拷贝的录制输入。
#[derive(Clone, Copy)]
pub(crate) struct ColorScopeDraw {
    handles: ComputeHandles,
    set: DescSet,
    groups: (u32, u32),
    params: ColorScopePushParams,
    bins: BufferHandle,
    readback: BufferHandle,
}

impl ColorScopeDraw {
    #[must_use]
    pub(crate) fn new(
        handles: ComputeHandles,
        set: DescSet,
        extent: vk::Extent2D,
        params: ColorScopePushParams,
        bins: BufferHandle,
        readback: BufferHandle,
    ) -> Self {
        Self {
            handles,
            set,
            groups: color_scope_groups(extent),
            params,
            bins,
            readback,
        }
    }

    /// 清零 bins → 采样 dispatch → 异步拷贝到帧槽 Readback 缓冲，并同步下游 LDR 写入。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        let mut push = [0u8; COLOR_SCOPE_PUSH_BYTES as usize];
        push[..4].copy_from_slice(&self.params.frame_index.to_le_bytes());
        push[4..8].copy_from_slice(&self.params.ev.to_le_bytes());
        push[8..12].copy_from_slice(&self.params.wb[0].to_le_bytes());
        push[12..16].copy_from_slice(&self.params.wb[1].to_le_bytes());
        push[16..20].copy_from_slice(&self.params.wb[2].to_le_bytes());
        let region = vk::BufferCopy::default()
            .src_offset(0)
            .dst_offset(0)
            .size(COLOR_SCOPE_BINS_BYTES);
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
            device.cmd_copy_buffer(
                cb,
                self.bins.raw(),
                self.readback.raw(),
                std::slice::from_ref(&region),
            );
            // 双重收口：确保主机读取可见，且本 pass 对 LDR 的计算读取先于 `AfterPostLdr` 布局迁移与颜色写。
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::TRANSFER
                    | vk::PipelineStageFlags::COMPUTE_SHADER,
                src_access: vk::AccessFlags::TRANSFER_WRITE,
                dst_stage: vk::PipelineStageFlags::HOST
                    | vk::PipelineStageFlags::FRAGMENT_SHADER
                    | vk::PipelineStageFlags::COMPUTE_SHADER
                    | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                dst_access: vk::AccessFlags::HOST_READ,
            }
            .record(device, cb);
        }
    }
}
