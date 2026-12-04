//! 宿主回读能力：`GpuBuffer` 与 `ResidentBuffer` 的 `read` 统一成一个 trait，供 BRP 读数族
//! 复用同一套「分配 + 读 + 报错」标准件。

use super::gpu_buffer::GpuBuffer;
use super::resident_buffer::ResidentBuffer;
use crate::common::error::Result;

/// 宿主可回读一段字节的能力。
pub trait HostRead {
    /// 从 `offset` 读 `out.len()` 字节。越界或非宿主可见报错，不读。
    ///
    /// # Errors
    /// 同 [`GpuBuffer::read`]。
    fn host_read(&mut self, offset: u64, out: &mut [u8]) -> Result<()>;
}

impl HostRead for GpuBuffer {
    fn host_read(&mut self, offset: u64, out: &mut [u8]) -> Result<()> {
        self.read(offset, out)
    }
}

impl HostRead for ResidentBuffer {
    fn host_read(&mut self, offset: u64, out: &mut [u8]) -> Result<()> {
        self.read(offset, out)
    }
}
