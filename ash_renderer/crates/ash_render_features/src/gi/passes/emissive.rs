//! 自发光三角形表分块规划/并行展开与光源侧采样清单 pass 录制束。

use ash::{vk, Device};

use ash_common::bytes::put_u32s;
use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff, IndirectSlice};
use crate::gi::resources::GI_EMISSIVE_CDF_BLOCK_COUNT;

pub const GI_LIGHT_SAMPLING_PUSH_SIZE: u32 = 8;
pub const GI_EMISSIVE_PLAN_PUSH_SIZE: u32 = 56;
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
        unsafe {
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

/// 自发光三角形分块规划录制输入（扫描 `presence[0..instance_count)`，写 `emissive_chunks` 与 indirect 组数）。
#[derive(Clone, Copy)]
pub struct GiEmissivePlanDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_EMISSIVE_PLAN_PUSH_SIZE as usize],
    pub groups: u32,
    pub gi_set: DescSet,
    pub instance_set: DescSet,
}

impl GiEmissivePlanDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            self.pass.record(
                device,
                cb,
                &[self.gi_set, self.instance_set],
                &self.push,
                self.groups,
                Handoff::ComputeIndirectReadWrite,
            );
        }
    }
}

/// 自发光三角形表并行展开录制输入（`vkCmdDispatchIndirect`，每工作组 64 条三角形并行）。
#[derive(Clone, Copy)]
pub struct GiEmissiveBuildDraw {
    pub pass: ComputeHandles,
    pub dispatch_args_buf: vk::Buffer,
    pub gi_set: DescSet,
    pub instance_set: DescSet,
    pub ray_set: DescSet,
    pub texture_set: DescSet,
}

impl GiEmissiveBuildDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            self.pass.record_indirect(
                device,
                cb,
                &[
                    self.gi_set,
                    self.instance_set,
                    self.ray_set,
                    self.texture_set,
                ],
                &[],
                IndirectSlice::new(self.dispatch_args_buf, 32),
                Handoff::ComputeReadWrite,
            );
        }
    }
}

/// 自发光功率两级并行前缀和 CDF 录制输入（仅在脏帧紧接 `emissive_build` 录制，稳态零耗时）。
#[derive(Clone, Copy)]
pub struct GiEmissiveCdfDraw {
    pub block_scan: ComputeHandles,
    pub scan_blocks: ComputeHandles,
    pub add_blocks: ComputeHandles,
    pub gi_set: DescSet,
}

impl GiEmissiveCdfDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            // 1. 4 组 × 64 线程 = 256 线程并行做块内 Kahan 前缀和 → ComputeReadWrite 闭合块和写入；
            self.block_scan.record(
                device,
                cb,
                &[self.gi_set],
                &[],
                GI_EMISSIVE_CDF_BLOCK_COUNT / 64,
                Handoff::ComputeReadWrite,
            );
            // 2. 单线程扫 256 个块总和转为独占块偏移 → ComputeReadWrite 闭合块偏移与总功率写入；
            self.scan_blocks.record(
                device,
                cb,
                &[self.gi_set],
                &[],
                1,
                Handoff::ComputeReadWrite,
            );
            // 3. 256 组回加独占块偏移并同步末元素到总功率槽 → ComputeReadWrite 闭合给下游 estimation 读。
            self.add_blocks.record(
                device,
                cb,
                &[self.gi_set],
                &[],
                GI_EMISSIVE_CDF_BLOCK_COUNT,
                Handoff::ComputeReadWrite,
            );
        }
    }
}

#[must_use]
pub fn pack_emissive_plan_push(
    instance_count: u32,
    changed: &[u32],
) -> [u8; GI_EMISSIVE_PLAN_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_EMISSIVE_PLAN_PUSH_SIZE as usize];
    let slot_count = changed.len().min(GI_EMISSIVE_CHANGED_CAPACITY);
    put_u32s(&mut push, 0, &[instance_count, slot_count as u32]);
    if slot_count > 0 {
        put_u32s(&mut push, 8, &changed[..slot_count]);
    }
    push
}

#[must_use]
pub fn emissive_plan_groups(instance_count: u32) -> u32 {
    u64::from(instance_count).div_ceil(64).max(1) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gi::resources::{
        GI_EMISSIVE_CAPACITY, GI_EMISSIVE_CDF_TOTAL_OFFSET,
    };

    fn cpu_two_level_cdf(fluxes: &[f32]) -> (Vec<f32>, f32) {
        let sanitize = |x: f32| if x > 0.0 && x < 1e30 { x } else { 0.0 };
        let count = fluxes.len().min(GI_EMISSIVE_CAPACITY as usize);
        let mut cdf = vec![0.0f32; count];
        let mut blocks = vec![0.0f32; GI_EMISSIVE_CDF_BLOCK_COUNT as usize];
        // Pass 1: cs_block_scan
        for (block, slot) in blocks.iter_mut().enumerate() {
            let start = block * 512;
            if start >= count {
                *slot = 0.0;
                continue;
            }
            let end = (start + 512).min(count);
            let mut acc = 0.0f32;
            let mut comp = 0.0f32;
            for i in start..end {
                let s = sanitize(fluxes[i]);
                let y = s - comp;
                let t = acc + y;
                comp = (t - acc) - y;
                acc = t.max(acc);
                cdf[i] = acc;
            }
            *slot = acc;
        }
        // Pass 2: cs_scan_blocks
        let mut acc = 0.0f32;
        let mut comp = 0.0f32;
        for slot in &mut blocks {
            let s = sanitize(*slot);
            *slot = acc;
            let y = s - comp;
            let t = acc + y;
            comp = (t - acc) - y;
            acc = t.max(acc);
        }
        let mut total_flux = if count > 0 { acc } else { 0.0 };
        // Pass 3: cs_add_blocks
        if count > 0 {
            let last = count - 1;
            for (block, &offset) in blocks.iter().enumerate().skip(1) {
                let start = block * 512;
                if start >= count {
                    break;
                }
                let end = (start + 512).min(count);
                for (i, v) in cdf[start..end].iter_mut().enumerate() {
                    *v += offset;
                    if start + i == last {
                        total_flux = *v;
                    }
                }
            }
        }
        (cdf, total_flux)
    }

    #[test]
    fn emissive_and_light_push_layouts() {
        let full = pack_emissive_plan_push(2452, &[]);
        assert_eq!(u32::from_le_bytes(full[0..4].try_into().unwrap()), 2452);
        assert_eq!(u32::from_le_bytes(full[4..8].try_into().unwrap()), 0);
        let inc = pack_emissive_plan_push(2452, &[7, 9]);
        assert_eq!(u32::from_le_bytes(inc[4..8].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(inc[8..12].try_into().unwrap()), 7);
        assert_eq!(emissive_plan_groups(2452), 39);
        assert_eq!(emissive_plan_groups(0), 1);
        let lp = pack_light_sampling_push(128, 3);
        assert_eq!(u32::from_le_bytes(lp[0..4].try_into().unwrap()), 128);
        assert_eq!(u32::from_le_bytes(lp[4..8].try_into().unwrap()), 3);
    }

    #[test]
    fn emissive_cdf_wgsl_contract_matches_host_schema() {
        let wgsl = include_str!("../../../../../shaders/common/gi/emissive.wgsl");
        assert!(wgsl.contains("const GI_EMISSIVE_CDF_BLOCK_ELEMS: u32 = 512u;"));
        assert!(wgsl.contains("const GI_EMISSIVE_CDF_BLOCK_COUNT: u32 = 256u;"));
        assert!(wgsl.contains("const GI_EMISSIVE_CDF_TOTAL_INDEX: u32 = GI_EMISSIVE_CAPACITY + GI_EMISSIVE_CDF_BLOCK_COUNT;"));
        assert_eq!(
            GI_EMISSIVE_CDF_TOTAL_OFFSET,
            u64::from(GI_EMISSIVE_CAPACITY + GI_EMISSIVE_CDF_BLOCK_COUNT) * 4
        );
    }

    #[test]
    fn two_level_emissive_cdf_is_monotonic_accurate_and_handles_edge_sizes() {
        let (empty_cdf, empty_total) = cpu_two_level_cdf(&[]);
        assert!(empty_cdf.is_empty());
        assert_eq!(empty_total, 0.0);

        for n in [1usize, 2, 511, 512, 513, 1024, 6025] {
            let mut fluxes = vec![0.01f32; n];
            if n >= 8 {
                for slot in fluxes.iter_mut().take(8) {
                    *slot = 25_000.0;
                }
            }
            let expected_total: f64 = fluxes.iter().map(|&v| f64::from(v)).sum();
            let (cdf, total) = cpu_two_level_cdf(&fluxes);
            assert_eq!(cdf.len(), n);
            assert_eq!(total, *cdf.last().unwrap(), "n={n}: total 必须与 cdf 末元素逐位一致");
            for pair in cdf.windows(2) {
                assert!(pair[1] >= pair[0], "n={n}: CDF 非单调");
            }
            let rel_err = (f64::from(total) - expected_total).abs() / expected_total;
            assert!(rel_err < 1e-5, "n={n}: 总功率误差 {rel_err:.3e}");
        }

        let dirty = [f32::NAN, -3.0, f32::INFINITY, 12.5, 0.0, 7.5];
        let (cdf, total) = cpu_two_level_cdf(&dirty);
        assert_eq!(cdf, vec![0.0, 0.0, 0.0, 12.5, 12.5, 20.0]);
        assert_eq!(total, 20.0);
    }
}
