//! `DeviceStorage` 可见性环（b3 视锥标记 / b6 遮挡标记 / b8 LOD 档位）的 GPU 侧默认填充、
//! 脏槽清零与异步诊断镜像拷贝录制束。

use ash::{vk, Device};

use crate::core::device::barrier::MemoryBarrierDesc;
use crate::core::device::buffer::{align_up, BufferHandle, BufferRole, GpuBuffer, MemoryContract};
use crate::core::device::context::MAX_FRAMES_IN_FLIGHT;
use crate::error::{Result, VulkanError};

use super::instance_records::{LOD_LEVEL_SIZE, MARK_SIZE, OCC_MARK_SIZE};

/// 单帧异步诊断拷贝指令：把 b3/b6/b8 有效前缀（`copy_bytes`）拷进本槽 `Readback` 缓冲。
#[derive(Clone, Copy)]
pub struct InstanceDiagCopy {
    pub mark_src: BufferHandle,
    pub occ_src: BufferHandle,
    pub lod_src: BufferHandle,
    pub dst: BufferHandle,
    pub copy_bytes: u64,
    pub stride: u64,
}

/// 一帧对 `DeviceStorage` 可见性环（b3/b6/b8）的 GPU 侧清零/默认填充与异步诊断拷贝束。
#[derive(Default)]
pub struct VisibilityRingOps {
    /// 视锥剔除关闭且非空时，GPU 侧把 b3 前 `bound` 槽填 1（全可见）。
    pub fill_marks_visible: Option<(BufferHandle, u32)>,
    /// 遮挡剔除跳过且非空时，GPU 侧把 b6 前 `bound` 槽填 1（全可见）。
    pub fill_occ_visible: Option<(BufferHandle, u32)>,
    /// LOD 变体表脏行需在选档前 GPU 侧把对应 b8 槽清 0（重置迟滞历史）。
    pub clear_lod_slots: Vec<u32>,
    /// b8 LOD 档位环句柄（供 `clear_lod_slots` 写入）。
    pub lod_level_buffer: Option<BufferHandle>,
    /// LOD 关闭且非空时，GPU 侧把 b8 前 `bound` 槽填 0（最细档）。
    pub fill_lod_zero: Option<(BufferHandle, u32)>,
    /// 异步诊断镜像拷贝（② 段末尾录入，零停顿）。
    pub diag_copy: Option<InstanceDiagCopy>,
}

/// 每帧槽一份懒增长 `Readback` 镜像，管理异步拷出 stride/bound 的原子发布与读取。
pub(super) struct DiagReadbackRing {
    buffers: [Option<GpuBuffer>; MAX_FRAMES_IN_FLIGHT],
    committed_stride: [u64; MAX_FRAMES_IN_FLIGHT],
    pending_stride: [u64; MAX_FRAMES_IN_FLIGHT],
    copied_bound: [u32; MAX_FRAMES_IN_FLIGHT],
}

impl Default for DiagReadbackRing {
    fn default() -> Self {
        Self {
            buffers: std::array::from_fn(|_| None),
            committed_stride: [0; MAX_FRAMES_IN_FLIGHT],
            pending_stride: [0; MAX_FRAMES_IN_FLIGHT],
            copied_bound: [0; MAX_FRAMES_IN_FLIGHT],
        }
    }
}

impl DiagReadbackRing {
    pub(super) fn prepare(
        &mut self,
        device: &Device,
        contract: &MemoryContract,
        slot: usize,
        bound: u32,
        sources: [BufferHandle; 3],
    ) -> Result<Option<InstanceDiagCopy>> {
        if bound == 0 {
            self.pending_stride[slot] = 0;
            return Ok(None);
        }
        let copy_bytes = u64::from(bound) * MARK_SIZE;
        let stride = align_up(copy_bytes, 256);
        let needed = stride * 3;
        let need_alloc = self.buffers[slot]
            .as_ref()
            .is_none_or(|b| b.allocation_size() < needed);
        if need_alloc {
            let cap = needed.max(4096);
            let buf = GpuBuffer::create(device, contract, cap, BufferRole::Readback)?;
            self.buffers[slot] = Some(buf);
            // 换了新缓冲后旧槽数据无效，待本帧提交后再发布有效长度与步距
            self.copied_bound[slot] = 0;
            self.committed_stride[slot] = 0;
        }
        // 只更新待提交步距，不覆盖上一轮已完成快照仍在使用的 committed_stride
        self.pending_stride[slot] = stride;
        let dst = self.buffers[slot]
            .as_ref()
            .map(GpuBuffer::buffer)
            .ok_or_else(|| VulkanError::Contract("内部矛盾：diag_readback 分配后仍缺席".into()))?;
        Ok(Some(InstanceDiagCopy {
            mark_src: sources[0],
            occ_src: sources[1],
            lod_src: sources[2],
            dst,
            copy_bytes,
            stride,
        }))
    }

    pub(super) fn on_submitted(&mut self, slot: usize, bound: u32) {
        self.copied_bound[slot] = bound;
        self.committed_stride[slot] = if bound > 0 {
            self.pending_stride[slot]
        } else {
            0
        };
    }

    #[must_use]
    pub(super) fn has_snapshot(&self, slot: usize) -> bool {
        self.copied_bound[slot] > 0 && self.buffers[slot].is_some()
    }

    pub(super) fn read_section(
        &mut self,
        slot: usize,
        section: u64,
        bound: u32,
        default_val: u32,
    ) -> Result<Vec<u32>> {
        let copied = self.copied_bound[slot].min(bound) as usize;
        if copied == 0 {
            return Ok(vec![default_val; bound as usize]);
        }
        let Some(buf) = self.buffers[slot].as_mut() else {
            return Ok(vec![default_val; bound as usize]);
        };
        let mut raw = vec![0u8; copied * 4];
        buf.read(section * self.committed_stride[slot], &mut raw)?;
        let mut out: Vec<u32> = raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect();
        if out.len() < bound as usize {
            out.resize(bound as usize, default_val);
        }
        Ok(out)
    }
}

impl VisibilityRingOps {
    /// 视锥剔除关闭时录 GPU 全可见填充 + `TRANSFER → COMPUTE` 屏障。
    ///
    /// # Safety
    /// `cb` 处于录制状态，且填充目标句柄在提交执行完前有效。
    pub unsafe fn record_fill_marks(&self, device: &Device, cb: vk::CommandBuffer) {
        if let Some((buf, bound)) = self.fill_marks_visible
            && bound > 0
        {
            unsafe {
                device.cmd_fill_buffer(cb, buf.raw(), 0, u64::from(bound) * MARK_SIZE, 1);
                transfer_to_compute_barrier().record(device, cb);
            }
        }
    }

    /// 遮挡跳过时录 GPU 全可见填充 + `TRANSFER → COMPUTE|TRANSFER` 屏障。
    ///
    /// # Safety
    /// `cb` 处于录制状态，且填充目标句柄在提交执行完前有效。
    pub unsafe fn record_fill_occ(&self, device: &Device, cb: vk::CommandBuffer) {
        if let Some((buf, bound)) = self.fill_occ_visible
            && bound > 0
        {
            unsafe {
                device.cmd_fill_buffer(cb, buf.raw(), 0, u64::from(bound) * OCC_MARK_SIZE, 1);
                transfer_to_compute_barrier().record(device, cb);
            }
        }
    }

    /// LOD 脏行清零（若开启选档）或 LOD 关闭整段填 0。
    ///
    /// # Safety
    /// `cb` 处于录制状态，且填充目标句柄在提交执行完前有效。
    pub unsafe fn record_lod_prep(&self, device: &Device, cb: vk::CommandBuffer) {
        if let Some((buf, bound)) = self.fill_lod_zero
            && bound > 0
        {
            unsafe {
                device.cmd_fill_buffer(cb, buf.raw(), 0, u64::from(bound) * LOD_LEVEL_SIZE, 0);
                transfer_to_compute_barrier().record(device, cb);
            }
            return;
        }
        if !self.clear_lod_slots.is_empty()
            && let Some(buf) = self.lod_level_buffer
        {
            unsafe {
                for &slot in &self.clear_lod_slots {
                    device.cmd_fill_buffer(
                        cb,
                        buf.raw(),
                        u64::from(slot) * LOD_LEVEL_SIZE,
                        LOD_LEVEL_SIZE,
                        0,
                    );
                }
                transfer_to_compute_barrier().record(device, cb);
            }
        }
    }

    /// ② 段剔除/遮挡/LOD 完成后把 b3/b6/b8 有效前缀异步拷入本槽 `Readback` 镜像。
    ///
    /// # Safety
    /// `cb` 处于录制状态，源与目标 buffer 句柄在提交执行完前有效且本槽镜像处于空闲态。
    pub unsafe fn record_diag_copy(&self, device: &Device, cb: vk::CommandBuffer) {
        let Some(copy) = self.diag_copy else {
            return;
        };
        if copy.copy_bytes == 0 {
            return;
        }
        unsafe {
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::COMPUTE_SHADER
                    | vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::SHADER_WRITE | vk::AccessFlags::TRANSFER_WRITE,
                dst_stage: vk::PipelineStageFlags::TRANSFER,
                dst_access: vk::AccessFlags::TRANSFER_READ,
            }
            .record(device, cb);
            for (src, dst_offset) in [
                (copy.mark_src, 0),
                (copy.occ_src, copy.stride),
                (copy.lod_src, copy.stride * 2),
            ] {
                let region = vk::BufferCopy::default()
                    .src_offset(0)
                    .dst_offset(dst_offset)
                    .size(copy.copy_bytes);
                device.cmd_copy_buffer(
                    cb,
                    src.raw(),
                    copy.dst.raw(),
                    std::slice::from_ref(&region),
                );
            }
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

fn transfer_to_compute_barrier() -> MemoryBarrierDesc {
    MemoryBarrierDesc {
        src_stage: vk::PipelineStageFlags::TRANSFER,
        src_access: vk::AccessFlags::TRANSFER_WRITE,
        dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER | vk::PipelineStageFlags::TRANSFER,
        dst_access: vk::AccessFlags::SHADER_READ
            | vk::AccessFlags::SHADER_WRITE
            | vk::AccessFlags::TRANSFER_READ,
    }
}
