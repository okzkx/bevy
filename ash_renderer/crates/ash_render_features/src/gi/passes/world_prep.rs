//! 世界侧前置准备 pass：滚动 / 淘汰 / 整理组数计算、全分辨率 9-tap 几何平法线重建与屏幕播种录制束。
//!
//! `GiFlatNormalDraw::record` 尾屏障闭合平法线共享图写后计算读；`GiAllocDraw::record` 尾部发
//! `Handoff::ComputeIndirectReadWrite`，闭合播种写表与下游计算读写及间接派发之间的同步依赖。

use ash::{vk, Device};

use ash_common::bytes::put_u32s;
use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff};
use crate::gi::resources::{GI_ALLOC_PUSH_SIZE, GI_FLAT_NORMAL_PUSH_SIZE};

/// 全分辨率 9-tap 几何平法线重建 dispatch 的录制输入。
#[derive(Clone, Copy)]
pub struct GiFlatNormalDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_FLAT_NORMAL_PUSH_SIZE as usize],
    pub groups: (u32, u32),
    pub frame_set: DescSet,
    pub gbuffer_set: DescSet,
    pub target_set: DescSet,
}

impl GiFlatNormalDraw {
    /// 录一次全分辨率几何平法线重建；尾屏障闭合到下游播种/屏幕引导/上采样的计算读写依赖。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            self.pass.record_grid(
                device,
                cb,
                &[self.frame_set, self.gbuffer_set, self.target_set],
                &self.push,
                self.groups,
                Handoff::ComputeReadWrite,
            );
        }
    }
}

/// 打包全分辨率平法线重建 push（全分辨率宽/高）。
#[must_use]
pub fn pack_flat_normal_push(extent: vk::Extent2D) -> [u8; GI_FLAT_NORMAL_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_FLAT_NORMAL_PUSH_SIZE as usize];
    put_u32s(&mut push, 0, &[extent.width, extent.height]);
    push
}

/// 屏幕播种 dispatch 的录制输入。
#[derive(Clone, Copy)]
pub struct GiAllocDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_ALLOC_PUSH_SIZE as usize],
    pub groups: u32,
    pub frame_set: DescSet,
    pub gbuffer_set: DescSet,
    pub ibl_set: DescSet,
    pub scgi_set: DescSet,
}

impl GiAllocDraw {
    /// 录一次播种 dispatch；尾屏障覆盖 COMPUTE 读写与后续 Indirect Dispatch 交接。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer, gi_set: DescSet) {
        unsafe {
            self.pass.record(
                device,
                cb,
                &[
                    self.frame_set,
                    self.gbuffer_set,
                    self.ibl_set,
                    gi_set,
                    self.scgi_set,
                ],
                &self.push,
                self.groups,
                Handoff::ComputeIndirectReadWrite,
            );
        }
    }
}

/// 播种 push：低/全分辨率尺寸 / 帧号 / 法线来源 / 历史有效性。
#[must_use]
pub fn pack_alloc_push(
    low: vk::Extent2D,
    full: vk::Extent2D,
    frame_index: u32,
    normal_source: u32,
    history_valid: u32,
) -> [u8; GI_ALLOC_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_ALLOC_PUSH_SIZE as usize];
    put_u32s(
        &mut push,
        0,
        &[
            low.width,
            low.height,
            full.width,
            full.height,
            frame_index,
            normal_source,
            history_valid,
            0,
        ],
    );
    push
}

/// 1/4 播种网格：低分辨率尺寸与 dispatch 组数。
pub fn alloc_grid(extent: vk::Extent2D) -> (vk::Extent2D, u32) {
    let low = vk::Extent2D {
        width: extent.width.max(1).div_ceil(4),
        height: extent.height.max(1).div_ceil(4),
    };
    let pixels = u64::from(low.width) * u64::from(low.height);
    (low, pixels.div_ceil(64) as u32)
}

#[must_use]
pub fn scrolling_groups(cascades: u32, res: u32) -> u32 {
    let threads = u64::from(cascades) * u64::from(res).pow(3);
    threads.div_ceil(64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_and_group_counts_round_up() {
        let (low, groups) = alloc_grid(vk::Extent2D {
            width: 1920,
            height: 1080,
        });
        assert_eq!((low.width, low.height), (480, 270));
        assert_eq!(groups, (480 * 270u32).div_ceil(64));
        assert_eq!(scrolling_groups(4, 32), (131_072u32).div_ceil(64));
    }

    #[test]
    fn alloc_push_offsets() {
        let push = pack_alloc_push(
            vk::Extent2D { width: 480, height: 270 },
            vk::Extent2D { width: 1920, height: 1080 },
            77,
            1,
            1,
        );
        let word = |i: usize| u32::from_le_bytes(push[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!([word(0), word(1), word(2), word(3)], [480, 270, 1920, 1080]);
        assert_eq!([word(4), word(5), word(6)], [77, 1, 1]);
    }
}
