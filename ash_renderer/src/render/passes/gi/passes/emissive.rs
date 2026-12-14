//! 自发光三角形表重建与光源侧采样清单 pass 录制束。

use ash::{vk, Device};

use crate::common::bytes::put_u32s;
use crate::render::core::binding::set_layout::DescSet;
use crate::render::core::record::compute::{ComputeHandles, Handoff};

pub const GI_LIGHT_SAMPLING_PUSH_SIZE: u32 = 8;
pub const GI_EMISSIVE_BUILD_PUSH_SIZE: u32 = 56;
pub const GI_EMISSIVE_CHANGED_CAPACITY: usize = 12;

/// 光源侧采样清单录制输入（先于 estimation 录）。
#[derive(Clone, Copy)]
pub struct GiLightSampleDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_LIGHT_SAMPLING_PUSH_SIZE as usize],
    pub groups: u32,
    pub gi_set: DescSet,
    pub instance_set: DescSet,
    pub ray_set: DescSet,
    pub texture_set: DescSet,
}

impl GiLightSampleDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        self.pass.record(
            device,
            cb,
            &[
                self.gi_set,
                self.instance_set,
                self.ray_set,
                self.texture_set,
            ],
            &self.push,
            self.groups,
            Handoff::ComputeReadWrite,
        );
    }
}

#[must_use]
pub fn pack_light_sampling_push(
    sample_count: u32,
    light_count: u32,
) -> [u8; GI_LIGHT_SAMPLING_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_LIGHT_SAMPLING_PUSH_SIZE as usize];
    put_u32s(&mut push, 0, &[sample_count, light_count]);
    push
}

#[must_use]
pub fn light_sampling_groups(sample_count: u32) -> u32 {
    u64::from(sample_count).div_ceil(64) as u32
}

/// 自发光三角形表重建录制输入（先于清单与 estimation 录）。
#[derive(Clone, Copy)]
pub struct GiEmissiveBuildDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_EMISSIVE_BUILD_PUSH_SIZE as usize],
    pub groups: u32,
    pub gi_set: DescSet,
    pub instance_set: DescSet,
    pub ray_set: DescSet,
    pub texture_set: DescSet,
}

impl GiEmissiveBuildDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        self.pass.record(
            device,
            cb,
            &[
                self.gi_set,
                self.instance_set,
                self.ray_set,
                self.texture_set,
            ],
            &self.push,
            self.groups,
            Handoff::ComputeReadWrite,
        );
    }
}

#[must_use]
pub fn pack_emissive_build_push(
    object_capacity: u32,
    changed: &[u32],
) -> [u8; GI_EMISSIVE_BUILD_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_EMISSIVE_BUILD_PUSH_SIZE as usize];
    let slot_count = changed.len().min(GI_EMISSIVE_CHANGED_CAPACITY);
    put_u32s(&mut push, 0, &[object_capacity, slot_count as u32]);
    if slot_count > 0 {
        put_u32s(&mut push, 8, &changed[..slot_count]);
    }
    push
}

#[must_use]
pub fn emissive_build_groups(object_capacity: u32) -> u32 {
    u64::from(object_capacity).div_ceil(64) as u32
}

#[must_use]
pub fn emissive_build_groups_for(changed_count: usize) -> u32 {
    changed_count.div_ceil(64).max(1) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emissive_and_light_push_layouts() {
        let full = pack_emissive_build_push(131_072, &[]);
        assert_eq!(u32::from_le_bytes(full[0..4].try_into().unwrap()), 131_072);
        assert_eq!(u32::from_le_bytes(full[4..8].try_into().unwrap()), 0);
        let inc = pack_emissive_build_push(131_072, &[7, 9]);
        assert_eq!(u32::from_le_bytes(inc[4..8].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(inc[8..12].try_into().unwrap()), 7);
        assert_eq!(emissive_build_groups(131_072), 2048);
        assert_eq!(emissive_build_groups_for(0), 1);
        let lp = pack_light_sampling_push(128, 3);
        assert_eq!(u32::from_le_bytes(lp[0..4].try_into().unwrap()), 128);
        assert_eq!(u32::from_le_bytes(lp[4..8].try_into().unwrap()), 3);
    }
}
