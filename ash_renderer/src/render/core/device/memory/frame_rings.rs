//! 固定 `MAX_FRAMES_IN_FLIGHT` 份的帧槽 buffer 环。
//!
//! 只表达物理份数——"这条逻辑数据有 N 份物理 buffer，按帧索引取"。不表达写入
//! 协议：写某一槽之前等哪一槽的 fence 仍由调用方负责（见
//! `light_store.rs::write_dirty` 的"须在 `wait_for_slot` 之后调用"）。

use ash::Device;

use super::buffer_handle::BufferHandle;
use super::contract::MemoryContract;
use super::gpu_buffer::GpuBuffer;
use super::role::BufferRole;
use crate::common::error::Result;
use crate::render::MAX_FRAMES_IN_FLIGHT;

/// `MAX_FRAMES_IN_FLIGHT` 份帧槽 buffer。
pub struct FrameRings {
    buffers: Vec<GpuBuffer>,
}

impl FrameRings {
    /// 每个帧槽建一份同规格 buffer。失败时已建的 buffer 随局部变量 Drop。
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
        let buffers = (0..MAX_FRAMES_IN_FLIGHT)
            .map(|_| {
                GpuBuffer::create_with_families(device, contract, bytes, role, sharing_families)
            })
            .collect::<Result<_>>()?;
        Ok(Self { buffers })
    }

    /// 第 `frame` 帧对应槽；按 `% len` 归一，帧号不必先取模。
    #[must_use]
    pub fn slot(&self, frame: usize) -> &GpuBuffer {
        &self.buffers[frame % self.buffers.len()]
    }

    /// 同 [`Self::slot`] 的可变版本。
    pub fn slot_mut(&mut self, frame: usize) -> &mut GpuBuffer {
        let len = self.buffers.len();
        &mut self.buffers[frame % len]
    }

    /// 描述符绑定/绘制用的句柄。
    #[must_use]
    pub fn raw(&self, frame: usize) -> BufferHandle {
        self.slot(frame).buffer()
    }
}

impl std::ops::Deref for FrameRings {
    type Target = [GpuBuffer];

    fn deref(&self) -> &Self::Target {
        &self.buffers
    }
}

impl std::ops::DerefMut for FrameRings {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.buffers
    }
}
