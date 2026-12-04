//! 帧奇偶双缓冲：逻辑一份、物理两份，GPU 按 `frame & 1` 选写、读上一帧那一份。
//!
//! 与 [`FrameRings`](super::frame_rings::FrameRings) 的区别：帧环是「当前帧用第
//! `frame % N` 槽」的轮转；帧奇偶是「本帧写 A/B 之一、读另一份」的乒乓，读的是**上一帧**
//! 写的那份，不是当前槽。物理两份恰好等于 `MAX_FRAMES_IN_FLIGHT = 2` 只是巧合，语义按
//! 奇偶、不按帧槽。

use ash::Device;

use super::buffer_handle::BufferHandle;
use super::contract::MemoryContract;
use super::gpu_buffer::GpuBuffer;
use super::role::BufferRole;
use crate::common::error::Result;

/// 帧奇偶两份 buffer（乒乓）。
pub struct FrameParity {
    buffers: [GpuBuffer; 2],
}

impl FrameParity {
    /// 每个奇偶份建一份同规格 buffer。失败时已建的 buffer 随局部变量 Drop。
    ///
    /// # Errors
    /// buffer 创建/内存分配失败。
    pub fn new(
        device: &Device,
        contract: &MemoryContract,
        bytes: u64,
        role: BufferRole,
    ) -> Result<Self> {
        Self::with_families(device, contract, bytes, role, &[])
    }

    /// 同 [`Self::new`]，`sharing_families` 给两个不同队列族时按 CONCURRENT 创建。
    ///
    /// # Errors
    /// 同 [`Self::new`]。
    pub fn with_families(
        device: &Device,
        contract: &MemoryContract,
        bytes: u64,
        role: BufferRole,
        sharing_families: &[u32],
    ) -> Result<Self> {
        let a = GpuBuffer::create_with_families(device, contract, bytes, role, sharing_families)?;
        let b = GpuBuffer::create_with_families(device, contract, bytes, role, sharing_families)?;
        Ok(Self { buffers: [a, b] })
    }

    /// 第 `index` 份的可变版（建表初值写、BRP 回读）。
    pub fn buffer_mut(&mut self, index: usize) -> &mut GpuBuffer {
        &mut self.buffers[index]
    }

    /// 描述符绑定用的句柄。
    #[must_use]
    pub fn raw(&self, index: usize) -> BufferHandle {
        self.buffers[index].buffer()
    }

    /// 两份依次可变访问（建表初值写）。
    pub fn iter_mut(&mut self) -> std::slice::IterMut<'_, GpuBuffer> {
        self.buffers.iter_mut()
    }
}
