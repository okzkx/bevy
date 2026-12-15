//! GPU 环的 host 侧读回工具：复用 scratch 缓冲与输出 `Vec<u32>`，稳态每帧零堆分配
//!（调用方须在 `wait_for_slot` 的 fence 保护内）。

use crate::{common::error::VulkanError, render::GpuBuffer};

/// 读 `u32` 环前 `len` 字节并按小端解包进 `out`（复用 `scratch` 与 `out` 容量，零额外堆分配）；
/// 尾部不足 4B 的残字节丢弃。
pub(super) fn read_ring_into(
    ring: &mut GpuBuffer,
    len: usize,
    scratch: &mut Vec<u8>,
    out: &mut Vec<u32>,
) -> Result<(), VulkanError> {
    scratch.resize(len, 0);
    ring.read(0, &mut scratch[..len])?;
    unpack_u32_le_into(&scratch[..len], out);
    Ok(())
}

fn unpack_u32_le_into(bytes: &[u8], out: &mut Vec<u32>) {
    out.clear();
    out.extend(bytes.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)));
}

#[cfg(test)]
mod tests {
    use super::unpack_u32_le_into;

    #[test]
    fn unpack_u32_le_into_reuses_buffer_and_ignores_trailing_bytes() {
        let mut out = vec![99u32; 8];
        let cap = out.capacity();
        let bytes = [1u8, 0, 0, 0, 0x78, 0x56, 0x34, 0x12, 0xFF, 0xEE];
        unpack_u32_le_into(&bytes, &mut out);
        assert_eq!(out, vec![1, 0x1234_5678]);
        assert_eq!(out.capacity(), cap);
    }
}
