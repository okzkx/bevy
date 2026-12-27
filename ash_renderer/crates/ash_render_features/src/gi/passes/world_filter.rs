//! 世界侧 patch 级空间滤波与时域后滤波录制束（GPU-driven Indirect Dispatch）。

use ash::{vk, Device};

use ash_common::bytes::{put_f32, put_u32s};
use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff, IndirectSlice};
use crate::gi::resources::{GI_SPATIAL_FILTER_PUSH_SIZE, GI_TEMPORAL_FILTER_PUSH_SIZE};

#[derive(Clone, Copy)]
pub struct GiSpatialFilterDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_SPATIAL_FILTER_PUSH_SIZE as usize],
    pub dispatch_args_buf: vk::Buffer,
    pub frame_set: DescSet,
    pub gi_set: DescSet,
}

impl GiSpatialFilterDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            self.pass.record_indirect(
                device,
                cb,
                &[self.frame_set, self.gi_set],
                &self.push,
                IndirectSlice::new(self.dispatch_args_buf, 0),
                Handoff::ComputeReadWrite,
            );
        }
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
    pub dispatch_args_buf: vk::Buffer,
    pub frame_set: DescSet,
    pub gi_set: DescSet,
}

impl GiTemporalFilterDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            self.pass.record_indirect(
                device,
                cb,
                &[self.frame_set, self.gi_set],
                &self.push,
                IndirectSlice::new(self.dispatch_args_buf, 0),
                Handoff::ComputeReadWrite,
            );
        }
    }
}

#[must_use]
pub fn pack_temporal_filter_push(
    enabled: bool,
    capacity: u32,
    frame_index: u32,
    read_raw: bool,
    smoothing: f32,
) -> [u8; GI_TEMPORAL_FILTER_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_TEMPORAL_FILTER_PUSH_SIZE as usize];
    put_u32s(
        &mut push,
        0,
        &[u32::from(enabled), capacity, frame_index, u32::from(read_raw)],
    );
    put_f32(&mut push, 16, smoothing);
    push
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_push_layouts() {
        let sp = pack_spatial_filter_push(true, 4, 77, 65_536, 1.5);
        assert_eq!(u32::from_le_bytes(sp[0..4].try_into().unwrap()), 1);
        assert!((f32::from_le_bytes(sp[16..20].try_into().unwrap()) - 1.5).abs() < f32::EPSILON);
        let off = pack_spatial_filter_push(false, 4, 3, 1024, 2.0);
        assert_eq!(u32::from_le_bytes(off[0..4].try_into().unwrap()), 0);
        let tp = pack_temporal_filter_push(true, 65_536, 9, true, 0.75);
        assert_eq!(u32::from_le_bytes(tp[12..16].try_into().unwrap()), 1);
        assert!((f32::from_le_bytes(tp[16..20].try_into().unwrap()) - 0.75).abs() < f32::EPSILON);
    }

    #[test]
    fn blelloch_defrag_preserves_order_and_zero_moves_without_holes() {
        let defrag = include_str!("../../../../../shaders/scene/gi/cache/defrag.wgsl");
        let eviction = include_str!("../../../../../shaders/scene/gi/cache/eviction.wgsl");
        let bounce = include_str!("../../../../../shaders/scene/gi/cache/bounce_alloc.wgsl");
        let sf = include_str!("../../../../../shaders/scene/gi/filter/spatial_filter.wgsl");
        let tf = include_str!("../../../../../shaders/scene/gi/filter/temporal_filter.wgsl");
        assert!(defrag.contains("var<workgroup> wg_scan: array<u32, 256>;"));
        assert!(defrag.contains("let no_moves = wg_wave_base == scan && wg_wave_live == wave_len;"));
        assert!(eviction.contains("if (gi.ring.w != 0u)"));
        assert!(bounce.contains("if (request.cell.y > 1u)"));
        assert!(sf.contains("let step_world = voxel * radius_cells;"));
        assert!(sf.contains("let self_weight = 1.0;"));
        assert!(tf.contains("const TEMPORAL_WEIGHT_MAX: f32 = 0.92;"));

        // 模拟 256 元 Blelloch 独占前缀和：零空洞时 0 搬移，含空洞时严格保序压紧。
        let run_wave = |live_flags: &[bool], write_base: usize, scan: usize| -> (Vec<usize>, usize) {
            let mut wg = [0u32; 256];
            for (lid, slot) in wg.iter_mut().enumerate() {
                let l0 = u32::from(live_flags.get(lid * 2).copied().unwrap_or(false));
                let l1 = u32::from(live_flags.get(lid * 2 + 1).copied().unwrap_or(false));
                *slot = l0 + l1;
            }
            let mut stride = 1usize;
            while stride < 256 {
                for lid in 0..256 {
                    let idx = (lid + 1) * (stride << 1) - 1;
                    if idx < 256 {
                        wg[idx] += wg[idx - stride];
                    }
                }
                stride <<= 1;
            }
            let total = wg[255] as usize;
            wg[255] = 0;
            let mut stride = 128usize;
            while stride >= 1 {
                for lid in 0..256 {
                    let idx = (lid + 1) * (stride << 1) - 1;
                    if idx < 256 {
                        let t = wg[idx - stride];
                        wg[idx - stride] = wg[idx];
                        wg[idx] += t;
                    }
                }
                stride >>= 1;
            }
            if write_base == scan && total == live_flags.len() {
                return ((scan..scan + live_flags.len()).collect(), 0);
            }
            let mut dsts = Vec::new();
            let mut moves = 0usize;
            for (lid, &scan_off) in wg.iter().enumerate() {
                let base = write_base + scan_off as usize;
                let l0 = live_flags.get(lid * 2).copied().unwrap_or(false);
                let l1 = live_flags.get(lid * 2 + 1).copied().unwrap_or(false);
                if l0 {
                    dsts.push(base);
                    if base != scan + lid * 2 {
                        moves += 1;
                    }
                }
                if l1 {
                    let d1 = base + usize::from(l0);
                    dsts.push(d1);
                    if d1 != scan + lid * 2 + 1 {
                        moves += 1;
                    }
                }
            }
            (dsts, moves)
        };

        let all_live = vec![true; 512];
        let (dsts_zero, moves_zero) = run_wave(&all_live, 512, 512);
        assert_eq!(moves_zero, 0, "零空洞波必须 0 搬移");
        assert_eq!(dsts_zero.len(), 512);

        let sparse: Vec<bool> = (0..512).map(|i| i % 3 != 1).collect();
        let expected_live = sparse.iter().filter(|&&b| b).count();
        let (dsts_sparse, moves_sparse) = run_wave(&sparse, 0, 0);
        assert_eq!(dsts_sparse, (0..expected_live).collect::<Vec<_>>(), "压紧必须严格保序");
        assert!(moves_sparse > 0);
    }
}
