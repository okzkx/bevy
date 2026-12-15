//! 透明层配置与 bitonic 排序网络纯函数。

use crate::common::bytes::put_u32;
use crate::common::error::{Result, VulkanError};

/// 透明行容量，索引列表、深度键、命令环都按它分配。在场行数超过它时
/// `TransparentPasses::collect` 显式报错不截断。
pub const TRANSPARENT_CAPACITY: u32 = 16384;

/// `collect` / `gather` 的 push 大小：一个 `u32` 在场行数。
pub const TRANSPARENT_PUSH_SIZE: u32 = 4;

/// `sort` 的 push 大小：`(k, j)` 两个 `u32`。
pub const TRANSPARENT_SORT_PUSH: u32 = 8;

/// 透明段执行门控：空场或无透明材质行时跳过全部 105 趟排序、填充与空前向 pass。
#[must_use]
pub(crate) fn transparent_skip_reason(
    instance_count: u32,
    has_transparent_material: bool,
) -> Option<&'static str> {
    if instance_count == 0 {
        Some("空场")
    } else if !has_transparent_material {
        Some("无透明材质行")
    } else {
        None
    }
}

/// 预生成 bitonic 排序的 `(k, j)` 序列：`k` 从 2 倍增到 `n`，每个 `k` 下 `j` 从 `k/2` 减半到 1。
///
/// # Errors
/// `n` 不是 2 的幂。
pub(crate) fn bitonic_sequence(n: u32) -> Result<Vec<[u8; TRANSPARENT_SORT_PUSH as usize]>> {
    if !n.is_power_of_two() {
        return Err(VulkanError::Init(format!("bitonic 容量 {n} 不是 2 的幂")));
    }
    let mut passes = Vec::new();
    let mut k = 2u32;
    while k <= n {
        let mut j = k / 2;
        while j >= 1 {
            let mut push = [0u8; TRANSPARENT_SORT_PUSH as usize];
            put_u32(&mut push, 0, k);
            put_u32(&mut push, 4, j);
            passes.push(push);
            j /= 2;
        }
        k <<= 1;
    }
    Ok(passes)
}

#[cfg(test)]
mod tests {
    use super::{bitonic_sequence, transparent_skip_reason, TRANSPARENT_CAPACITY};

    #[test]
    fn transparent_gate_tracks_zero_to_one_to_zero_transitions() {
        assert_eq!(transparent_skip_reason(0, false), Some("空场"));
        assert_eq!(transparent_skip_reason(0, true), Some("空场"));
        assert_eq!(transparent_skip_reason(103, false), Some("无透明材质行"));
        assert_eq!(transparent_skip_reason(103, true), None);
        assert_eq!(transparent_skip_reason(103, false), Some("无透明材质行"));
    }

    /// 与 `transparent_sort.wgsl` 相同的排序网络，CPU 上跑。
    fn bitonic_sort(entries: &mut [(f32, u32)]) {
        let n = entries.len() as u32;
        let mut k = 2;
        while k <= n {
            let mut j = k / 2;
            while j > 0 {
                for gid in 0..n / 2 {
                    let i = (gid / j) * (2 * j) + (gid % j);
                    let partner = i + j;
                    let ascending = (i & k) == 0 || k == n;
                    if (ascending && entries[i as usize].0 > entries[partner as usize].0)
                        || (!ascending && entries[i as usize].0 < entries[partner as usize].0)
                    {
                        entries.swap(i as usize, partner as usize);
                    }
                }
                j /= 2;
            }
            k *= 2;
        }
    }

    #[test]
    fn bitonic_sequence_length_for_capacity_is_105() {
        let seq = bitonic_sequence(TRANSPARENT_CAPACITY).unwrap();
        // log2(16384) = 14 → 14 * 15 / 2 = 105 趟
        assert_eq!(seq.len(), 105);
        assert!(bitonic_sequence(12).is_err());
    }

    #[test]
    fn bitonic_half_dispatch_sorts_entire_network_and_keeps_indices_paired() {
        let mut entries = vec![
            (3.0_f32, 3),
            (0.0, 0),
            (2.0, 2),
            (1.0, 1),
            (7.0, 7),
            (4.0, 4),
            (6.0, 6),
            (5.0, 5),
        ];
        bitonic_sort(&mut entries);
        assert!(entries.windows(2).all(|pair| pair[0].0 <= pair[1].0));
        assert_eq!(
            entries.iter().map(|entry| entry.1).collect::<Vec<_>>(),
            [0, 1, 2, 3, 4, 5, 6, 7]
        );
    }

    #[test]
    fn bitonic_padding_moves_before_live_entries() {
        let mut entries = vec![
            (f32::NEG_INFINITY, 0),
            (f32::NEG_INFINITY, 1),
            (f32::NEG_INFINITY, 2),
            (f32::NEG_INFINITY, 3),
            (f32::NEG_INFINITY, 4),
            (f32::NEG_INFINITY, 5),
            (9.0, 90),
            (2.0, 20),
        ];
        bitonic_sort(&mut entries);
        assert_eq!(
            entries[6..].iter().map(|entry| entry.1).collect::<Vec<_>>(),
            [20, 90]
        );
        assert_eq!(
            entries[6..].iter().map(|entry| entry.0).collect::<Vec<_>>(),
            [2.0, 9.0]
        );
    }
}
