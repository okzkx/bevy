//! 世界侧 patch 级空间滤波与时域后滤波录制束。

use ash::{vk, Device};

use crate::common::bytes::{put_f32, put_u32s};
use crate::render::core::binding::set_layout::DescSet;
use crate::render::core::record::compute::{ComputeHandles, Handoff};

pub const GI_SPATIAL_FILTER_PUSH_SIZE: u32 = 24;
pub const GI_TEMPORAL_FILTER_PUSH_SIZE: u32 = 24;

#[derive(Clone, Copy)]
pub struct GiSpatialFilterDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_SPATIAL_FILTER_PUSH_SIZE as usize],
    pub groups: u32,
    pub frame_set: DescSet,
    pub gi_set: DescSet,
}

impl GiSpatialFilterDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        self.pass.record(
            device,
            cb,
            &[self.frame_set, self.gi_set],
            &self.push,
            self.groups,
            Handoff::ComputeReadWrite,
        );
    }
}

#[must_use]
pub fn pack_spatial_filter_push(
    enabled: bool,
    taps: u32,
    frame_index: u32,
    capacity: u32,
    radius_cells: f32,
) -> [u8; GI_SPATIAL_FILTER_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_SPATIAL_FILTER_PUSH_SIZE as usize];
    put_u32s(&mut push, 0, &[u32::from(enabled), taps, frame_index, capacity]);
    put_f32(&mut push, 16, radius_cells);
    push
}

#[derive(Clone, Copy)]
pub struct GiTemporalFilterDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_TEMPORAL_FILTER_PUSH_SIZE as usize],
    pub groups: u32,
    pub frame_set: DescSet,
    pub gi_set: DescSet,
}

impl GiTemporalFilterDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        self.pass.record(
            device,
            cb,
            &[self.frame_set, self.gi_set],
            &self.push,
            self.groups,
            Handoff::ComputeReadWrite,
        );
    }
}

#[must_use]
pub fn pack_temporal_filter_push(
    enabled: bool,
    capacity: u32,
    frame_index: u32,
    smoothing: f32,
) -> [u8; GI_TEMPORAL_FILTER_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_TEMPORAL_FILTER_PUSH_SIZE as usize];
    put_u32s(&mut push, 0, &[u32::from(enabled), capacity, frame_index, 0]);
    put_f32(&mut push, 16, smoothing);
    push
}

#[must_use]
pub fn spatial_filter_groups(capacity: u32) -> u32 {
    u64::from(capacity).div_ceil(64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_push_layouts_and_groups() {
        let sp = pack_spatial_filter_push(true, 4, 77, 65_536, 1.5);
        assert_eq!(u32::from_le_bytes(sp[0..4].try_into().unwrap()), 1);
        assert!((f32::from_le_bytes(sp[16..20].try_into().unwrap()) - 1.5).abs() < f32::EPSILON);
        let off = pack_spatial_filter_push(false, 4, 3, 1024, 2.0);
        assert_eq!(u32::from_le_bytes(off[0..4].try_into().unwrap()), 0);
        let tp = pack_temporal_filter_push(true, 65_536, 9, 0.75);
        assert!((f32::from_le_bytes(tp[16..20].try_into().unwrap()) - 0.75).abs() < f32::EPSILON);
        assert_eq!(spatial_filter_groups(65_536), 1024);
    }
}
