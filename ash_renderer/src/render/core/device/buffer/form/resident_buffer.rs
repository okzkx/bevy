//! 单份常驻 buffer：本文件只放 `ResidentBuffer`，与 `GpuBuffer` 分文件，便于按类型名定位。

use ash::Device;

use super::super::allocation::{BufferRole, GpuBuffer, MemoryContract};
use super::resident_usage::ResidentUsage;
use crate::common::error::Result;

/// 单份常驻表：包一层 `GpuBuffer`，创建时用 [`ResidentUsage`] 声明运行期写协议。
///
/// 只标注物理份数（一份）与宿主侧只读回读口 [`Self::read`]；不提供运行期任意写口——
/// 宿主运行期改写常驻表只发生在 `HostSlotSwap`，且走上传批次而非本类型。
pub struct ResidentBuffer {
    buffer: GpuBuffer,
}

impl ResidentBuffer {
    /// 按角色与写协议声明创建一份常驻 buffer。
    ///
    /// # Errors
    /// 同 [`GpuBuffer::create`]。
    pub fn create(
        device: &Device,
        contract: &MemoryContract,
        size: u64,
        role: BufferRole,
        usage: ResidentUsage,
    ) -> Result<Self> {
        Self::with_families(device, contract, size, role, usage, &[])
    }

    /// 同 [`Self::create`]，`sharing_families` 给两个不同队列族时按 CONCURRENT 创建。
    ///
    /// # Errors
    /// 同 [`GpuBuffer::create_with_families`]。
    pub fn with_families(
        device: &Device,
        contract: &MemoryContract,
        size: u64,
        role: BufferRole,
        _usage: ResidentUsage,
        sharing_families: &[u32],
    ) -> Result<Self> {
        let buffer =
            GpuBuffer::create_with_families(device, contract, size, role, sharing_families)?;
        Ok(Self { buffer })
    }

    /// 回读一段（BRP）：读是只读，任何形态都允许。
    ///
    /// # Errors
    /// 同 [`GpuBuffer::read`]。
    pub fn read(&mut self, offset: u64, out: &mut [u8]) -> Result<()> {
        self.buffer.read(offset, out)
    }
}

impl std::ops::Deref for ResidentBuffer {
    type Target = GpuBuffer;

    fn deref(&self) -> &Self::Target {
        &self.buffer
    }
}
