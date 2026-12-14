//! 屏幕消费链录制束：1/4 查表（`screen_gather`）、1/4 去噪（`denoise`）与全分辨率双边上采样（`upsample`）。

use ash::{vk, Device};

use crate::common::bytes::put_u32s;
use crate::render::core::binding::set_layout::DescSet;
use crate::render::core::record::compute::{ComputeHandles, Handoff};

pub const GI_SCREEN_GATHER_PUSH_SIZE: u32 = 32;
pub const GI_DENOISE_PUSH_SIZE: u32 = 24;
pub const GI_UPSAMPLE_PUSH_SIZE: u32 = 24;

/// 去噪步长序列。
pub const DENOISE_STEPS: [u32; 4] = [1, 2, 2, 3];

#[derive(Clone, Copy)]
pub struct GiScreenGatherDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_SCREEN_GATHER_PUSH_SIZE as usize],
    pub groups: u32,
    pub frame_set: DescSet,
    pub gi_set: DescSet,
    pub gbuffer_set: DescSet,
    pub target_set: DescSet,
}

impl GiScreenGatherDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        self.pass.record(
            device,
            cb,
            &[
                self.frame_set,
                self.gi_set,
                self.gbuffer_set,
                self.target_set,
            ],
            &self.push,
            self.groups,
            Handoff::ComputeReadWrite,
        );
    }
}

#[derive(Clone, Copy)]
pub struct GiDenoiseDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_DENOISE_PUSH_SIZE as usize],
    pub groups: u32,
    pub frame_set: DescSet,
    pub gbuffer_set: DescSet,
    pub target_set: DescSet,
}

impl GiDenoiseDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        self.pass.record(
            device,
            cb,
            &[self.frame_set, self.gbuffer_set, self.target_set],
            &self.push,
            self.groups,
            Handoff::ComputeReadWrite,
        );
    }
}

#[derive(Clone, Copy)]
pub struct GiUpsampleDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_UPSAMPLE_PUSH_SIZE as usize],
    pub groups: u32,
    pub frame_set: DescSet,
    pub gbuffer_set: DescSet,
    pub target_set: DescSet,
}

impl GiUpsampleDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        self.pass.record(
            device,
            cb,
            &[self.frame_set, self.gbuffer_set, self.target_set],
            &self.push,
            self.groups,
            Handoff::ComputeReadWrite,
        );
    }
}

#[must_use]
pub fn pack_screen_gather_push(
    low: vk::Extent2D,
    full: vk::Extent2D,
    frame_index: u32,
    normal_source: u32,
    samples: u32,
) -> [u8; GI_SCREEN_GATHER_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_SCREEN_GATHER_PUSH_SIZE as usize];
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
            samples,
            0,
        ],
    );
    push
}

#[must_use]
pub fn pack_denoise_push(
    low: vk::Extent2D,
    full: vk::Extent2D,
    step: u32,
) -> [u8; GI_DENOISE_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_DENOISE_PUSH_SIZE as usize];
    put_u32s(
        &mut push,
        0,
        &[low.width, low.height, full.width, full.height, step, 0],
    );
    push
}

#[must_use]
pub fn pack_upsample_push(
    low: vk::Extent2D,
    full: vk::Extent2D,
    mode: u32,
) -> [u8; GI_UPSAMPLE_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_UPSAMPLE_PUSH_SIZE as usize];
    put_u32s(
        &mut push,
        0,
        &[low.width, low.height, full.width, full.height, mode, 0],
    );
    push
}

#[must_use]
pub fn upsample_groups(extent: vk::Extent2D) -> u32 {
    let pixels = u64::from(extent.width.max(1)) * u64::from(extent.height.max(1));
    pixels.div_ceil(64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gather_push_layout() {
        let push = pack_screen_gather_push(
            vk::Extent2D { width: 480, height: 270 },
            vk::Extent2D { width: 1920, height: 1080 },
            42,
            1,
            3,
        );
        let words: Vec<u32> = push
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect();
        assert_eq!(words, vec![480, 270, 1920, 1080, 42, 1, 3, 0]);
    }
}
