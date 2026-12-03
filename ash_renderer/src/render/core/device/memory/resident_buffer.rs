//! 单份常驻 buffer：本文件只放 `ResidentBuffer`，与 `GpuBuffer` 分文件，便于按类型名定位。

use ash::Device;

use super::contract::MemoryContract;
use super::gpu_buffer::GpuBuffer;
use super::role::BufferRole;
use crate::common::error::Result;

/// 单份常驻表：宿主或 GPU 以整表为单位更新，不存在每帧物理副本。
///
/// 只标注物理份数，不承诺写入协议与归还纪律——宿主增量写（对象表）与 GPU 原子写
/// （SCGI 的 `cell_patch`/`ring`）都用这个类型；写前是否等 fence 仍看调用点。
/// descriptor set 归 descriptor pool，也不属于本类型。
#[repr(transparent)]
pub struct ResidentBuffer(GpuBuffer);

impl ResidentBuffer {
    /// 按角色创建一份常驻 buffer。
    ///
    /// # Errors
    /// 同 [`GpuBuffer::create`]。
    pub fn create(
        device: &Device,
        contract: &MemoryContract,
        size: u64,
        role: BufferRole,
    ) -> Result<Self> {
        Self::with_families(device, contract, size, role, &[])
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
        sharing_families: &[u32],
    ) -> Result<Self> {
        GpuBuffer::create_with_families(device, contract, size, role, sharing_families).map(Self)
    }
}

impl std::ops::Deref for ResidentBuffer {
    type Target = GpuBuffer;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for ResidentBuffer {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
