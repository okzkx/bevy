//! 单份常驻 buffer：本文件只放 `ResidentBuffer`，与 `GpuBuffer` 分文件，便于按类型名定位。

use ash::Device;

use super::super::allocation::{BufferRole, GpuBuffer, MemoryContract};
use super::resident_usage::ResidentUsage;
use crate::common::error::Result;

/// 单份常驻表：一个 `GpuBuffer` 加一个访问形态标签。
///
/// 只标注物理份数（一份）与宿主侧可用操作；形态（谁写、靠什么防覆盖）见
/// [`ResidentUsage`]。构造初值用 [`Self::write_init`]，回读用 [`Self::read`]；不提供
/// 运行期任意写口——宿主运行期改写常驻表只发生在 `HostSlotSwap`，且走上传批次而非本类型。
pub struct ResidentBuffer {
    buffer: GpuBuffer,
    #[allow(dead_code)]
    usage: ResidentUsage,
}

impl ResidentBuffer {
    /// 按角色与形态创建一份常驻 buffer。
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
        usage: ResidentUsage,
        sharing_families: &[u32],
    ) -> Result<Self> {
        let buffer =
            GpuBuffer::create_with_families(device, contract, size, role, sharing_families)?;
        Ok(Self { buffer, usage })
    }

    /// 访问形态。
    #[allow(dead_code)]
    #[must_use]
    pub fn usage(&self) -> ResidentUsage {
        self.usage
    }

    /// 建表/重建初值：只在 GPU 首次使用前写。运行期宿主不写常驻表（宿主换槽表走上传批次）。
    ///
    /// # Errors
    /// 同 [`GpuBuffer::write`]。
    #[allow(dead_code)]
    pub fn write_init(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        self.buffer.write(offset, bytes)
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
