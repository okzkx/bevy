//! GPU 环的 host 侧读回工具：缺口环的整段读回解包（调用方在 wait_for_slot 的 fence 保护内）。

use crate::{common::error::VulkanError, render::GpuBuffer};

/// 读 u32 环前 `len` 字节并按小端解包（缺口环）：尾部不足 4B 的
/// 残字节丢弃，调用方按槽 `.get()` 取值，越界视同缺席。
pub(super) fn read_ring(ring: &mut GpuBuffer, len: usize) -> Result<Vec<u32>, VulkanError> {
    let mut bytes = vec![0u8; len];
    ring.read(0, &mut bytes)?;
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect())
}
