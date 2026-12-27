//! 自动曝光双段 compute（测光 + 单份共享状态时域适应 + 帧槽只读镜像拷贝）录制束。

use ash::{vk, Device};

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::device::barrier::MemoryBarrierDesc;
use ash_render_core::core::device::buffer::BufferHandle;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff};

use super::super::config::{measure_groups, EXPOSURE_STATE_BYTES};

/// 一帧的曝光录制输入：测光 + 可选复位清零 + 适应 + 异步镜像拷贝。
#[derive(Clone, Copy)]
pub(crate) struct ExposureDraw {
    pub measure: ComputeHandles,
    pub adapt: ComputeHandles,
    pub set: DescSet,
    pub state_gpu: BufferHandle,
    pub state_readback: BufferHandle,
    pub reset_state: bool,
}

impl ExposureDraw {
    /// 录测光 → 跨帧共享状态同步（按需清零）→ 适应 → 拷入帧槽只读镜像。
    ///
    /// 同步证据：
    /// - 跨帧 WAR/RAW：在修改共享 `state_gpu` 前串行上一帧 `tonemap`（fragment 读）、
    ///   `color_scope`（compute 读）、`cs_adapt`（compute 写）与镜像拷贝（transfer 读）；
    /// - 帧内交接：`cs_adapt` 写 → `tonemap`（fragment 读）+ `color_scope`（compute 读）+ 镜像拷贝（transfer 读），
    ///   拷贝结束后补 `TRANSFER_WRITE → HOST_READ` 供帧槽 fence 后无锁读回。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        let region = vk::BufferCopy::default()
            .src_offset(0)
            .dst_offset(0)
            .size(EXPOSURE_STATE_BYTES);
        unsafe {
            self.measure.record(
                device,
                cb,
                &[self.set],
                &[],
                measure_groups(),
                Handoff::ComputeRead,
            );
            // 跨帧共享状态保护：先等上一帧全部读/写完成再清零或读写。
            let prev_stages = vk::PipelineStageFlags::COMPUTE_SHADER
                | vk::PipelineStageFlags::FRAGMENT_SHADER
                | vk::PipelineStageFlags::TRANSFER;
            let prev_access = vk::AccessFlags::SHADER_READ
                | vk::AccessFlags::SHADER_WRITE
                | vk::AccessFlags::TRANSFER_READ
                | vk::AccessFlags::TRANSFER_WRITE;
            if self.reset_state {
                MemoryBarrierDesc {
                    src_stage: prev_stages,
                    src_access: prev_access,
                    dst_stage: vk::PipelineStageFlags::TRANSFER,
                    dst_access: vk::AccessFlags::TRANSFER_WRITE,
                }
                .record(device, cb);
                device.cmd_fill_buffer(cb, self.state_gpu.raw(), 0, EXPOSURE_STATE_BYTES, 0);
                MemoryBarrierDesc {
                    src_stage: vk::PipelineStageFlags::TRANSFER,
                    src_access: vk::AccessFlags::TRANSFER_WRITE,
                    dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER,
                    dst_access: vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                }
                .record(device, cb);
            } else {
                MemoryBarrierDesc {
                    src_stage: prev_stages,
                    src_access: prev_access,
                    dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER,
                    dst_access: vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                }
                .record(device, cb);
            }
            self.adapt.bind(device, cb, &[self.set]);
            device.cmd_dispatch(cb, 1, 1, 1);
            // 适应写 → tonemap / color_scope 读 & 镜像拷贝源读。
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::COMPUTE_SHADER,
                src_access: vk::AccessFlags::SHADER_WRITE,
                dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER
                    | vk::PipelineStageFlags::FRAGMENT_SHADER
                    | vk::PipelineStageFlags::TRANSFER,
                dst_access: vk::AccessFlags::SHADER_READ | vk::AccessFlags::TRANSFER_READ,
            }
            .record(device, cb);
            device.cmd_copy_buffer(
                cb,
                self.state_gpu.raw(),
                self.state_readback.raw(),
                std::slice::from_ref(&region),
            );
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::TRANSFER_WRITE,
                dst_stage: vk::PipelineStageFlags::HOST,
                dst_access: vk::AccessFlags::HOST_READ,
            }
            .record(device, cb);
        }
    }
}
