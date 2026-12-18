//! 贴图目标 Mip 级别需求账面：`residency_tick` 按显存预算写入降级锁定，
//! `flush_uploads` 读取并驱动后台按需换槽，彻底消灭超预算时的白图回退。

use std::collections::HashMap;

use bevy::asset::AssetId;
use bevy::image::Image;
use bevy::prelude::Resource;

/// 按显存预算锁定的低清 Mip 目标表：不在表内的流送贴图默认目标为全高清 Mip 0。
#[derive(Resource, Default, Debug)]
pub struct ImageMipDemand {
    /// 贴图身份 → 目标降级起始级（如尾部 128×128 对应的 `tail_base_mip`）。
    pinned_coarse: HashMap<AssetId<Image>, u32>,
}

impl ImageMipDemand {
    /// 查询某张贴图的目标降级起始级；`None` 表示允许升到全高清 Mip 0。
    #[must_use]
    pub fn pinned_base_mip(&self, id: AssetId<Image>) -> Option<u32> {
        self.pinned_coarse.get(&id).copied()
    }

    /// 锁定某张贴图降级到指定低清起始级（返回是否为新锁定或降得更粗）。
    pub fn pin_coarse(&mut self, id: AssetId<Image>, base_mip: u32) -> bool {
        match self.pinned_coarse.get_mut(&id) {
            Some(cur) if *cur >= base_mip => false,
            Some(cur) => {
                *cur = base_mip;
                true
            }
            None => {
                self.pinned_coarse.insert(id, base_mip);
                true
            }
        }
    }

    /// 解除某张贴图的降级锁定，允许其重新升回全高清 Mip 0。
    pub fn release(&mut self, id: AssetId<Image>) -> bool {
        self.pinned_coarse.remove(&id).is_some()
    }

    /// 清空全部降级锁定（关闭驻留管理或取消贴图预算时调用）。
    pub fn clear(&mut self) -> usize {
        let len = self.pinned_coarse.len();
        self.pinned_coarse.clear();
        len
    }

    /// 当前被预算锁在低清层级的贴图张数。
    #[must_use]
    pub fn pinned_count(&self) -> usize {
        self.pinned_coarse.len()
    }
}

/// 估算把一张贴图从 `from_mip` 切换到 `to_mip` 后的显存占用（字节）。
/// 每粗一级宽高各减半，面积降为 1/4（右移 2 位），下限夹到 4 KiB（匹配 Vulkan 常见对齐粒度）。
#[must_use]
pub fn estimated_mip_bytes(current_bytes: u64, from_mip: u32, to_mip: u32) -> u64 {
    if from_mip == to_mip {
        return current_bytes;
    }
    if to_mip > from_mip {
        let shift = (to_mip - from_mip).saturating_mul(2).min(60);
        (current_bytes >> shift).max(4096).min(current_bytes)
    } else {
        let shift = (from_mip - to_mip).saturating_mul(2).min(60);
        current_bytes.saturating_mul(1u64 << shift)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mip_bytes_estimator_scales_by_quarter_per_level() {
        // 2048² → 降 2 级到 512²：显存缩为 1/16（节省 93.75%）
        let mb4 = 4 * 1024 * 1024;
        assert_eq!(estimated_mip_bytes(mb4, 0, 2), mb4 / 16);
        assert_eq!(estimated_mip_bytes(mb4 / 16, 2, 0), mb4);
        assert_eq!(estimated_mip_bytes(mb4, 2, 2), mb4);
    }

    #[test]
    fn demand_tracks_pin_and_release() {
        let mut images = bevy::asset::Assets::<Image>::default();
        let id = images.add(Image::default()).id();
        let mut demand = ImageMipDemand::default();
        assert_eq!(demand.pinned_base_mip(id), None);
        assert!(demand.pin_coarse(id, 3));
        assert!(!demand.pin_coarse(id, 2)); // 不回退更细级
        assert!(demand.pin_coarse(id, 4)); // 允许更粗级
        assert_eq!(demand.pinned_base_mip(id), Some(4));
        assert!(demand.release(id));
        assert_eq!(demand.pinned_count(), 0);
    }
}
