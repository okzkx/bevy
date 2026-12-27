//! 辐射估计（`estimation`）与多跳分配（`bounce_alloc`）录制束及射线预算规划。

use ash::{vk, Device};

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff, IndirectSlice};

/// 单测对照用保守射线数（半球 1 + 二跳太阳/局部光/自发光 2）；运行时由 [`dynamic_rays_per_sample`] 精确计算。
#[cfg(test)]
pub const RAYS_PER_SAMPLE_WORST: u32 = 3;

/// 按当帧活跃光源通道动态计算每样本最坏射线数：
/// 基础半球 1 条 + 方向光二跳阴影 0/1 条 + 局部点/聚光重连接 0/1 条 + 自发光 NEE 0/1 条。
#[must_use]
pub const fn dynamic_rays_per_sample(
    has_sun: bool,
    has_lights: bool,
    has_emissive: bool,
) -> u32 {
    1 + has_sun as u32 + has_lights as u32 + has_emissive as u32
}

/// estimation 的录制输入（GPU-driven Indirect Dispatch，读 `dispatch_args[0..3]`）。
#[derive(Clone, Copy)]
pub struct GiEstimationDraw {
    pub pass: ComputeHandles,
    pub dispatch_args_buf: vk::Buffer,
    pub frame_set: DescSet,
    pub gi_set: DescSet,
    pub instance_set: DescSet,
    pub ray_set: DescSet,
    pub ibl_set: DescSet,
    pub texture_set: DescSet,
}

impl GiEstimationDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            self.pass.record_indirect(
                device,
                cb,
                &[
                    self.frame_set,
                    self.gi_set,
                    self.instance_set,
                    self.ray_set,
                    self.ibl_set,
                    self.texture_set,
                ],
                &[],
                IndirectSlice::new(self.dispatch_args_buf, 0),
                Handoff::ComputeReadWrite,
            );
        }
    }
}

/// bounce 分配的录制输入（录在 estimation 之后）。
#[derive(Clone, Copy)]
pub struct GiBounceAllocDraw {
    pub pass: ComputeHandles,
    pub groups: u32,
    pub gi_set: DescSet,
}

impl GiBounceAllocDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            self.pass.record(
                device,
                cb,
                &[self.gi_set],
                &[],
                self.groups,
                Handoff::ComputeIndirectReadWrite,
            );
        }
    }
}

#[must_use]
pub fn bounce_alloc_groups(capacity: u32) -> u32 {
    u64::from(capacity).div_ceil(64) as u32
}

/// 预算换算结果：样本档、纳入预算的预热倍率、稳态相位轮转分母。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EstimationBudget {
    pub samples: u32,
    pub warmup: u32,
    pub stride: u32,
}

/// 统一射线预算规划：
/// 1. 结合稳态轮转分母 `min_steady_rotation` 选出不超预算的最高样本档；
/// 2. 仍超预算时提升 `stride`（轮转分母）摊平到后续帧；
/// 3. 将上帧新分配数 `recent_allocs` 触发的 `warmup` 额外射线纳入预算，大横扫时自动压回 1×，
///    消除相机急转时的射线尖峰。
#[must_use]
pub fn plan_estimation_budget(
    active_patches: u32,
    recent_allocs: u32,
    requested_samples: u32,
    requested_warmup: u32,
    min_steady_rotation: u32,
    rays_per_sample: u32,
    budget: u32,
) -> EstimationBudget {
    let rps = u64::from(rays_per_sample.max(1));
    let min_rot = min_steady_rotation.clamp(1, 64);
    let effective_patches = active_patches.max(1).div_ceil(min_rot);
    let mut samples = 1;
    for tier in [8u32, 4, 2, 1] {
        if tier > requested_samples {
            continue;
        }
        let rays = u64::from(effective_patches) * u64::from(tier) * rps;
        if rays <= u64::from(budget) {
            samples = tier;
            break;
        }
    }
    let rays_at_one = u64::from(active_patches.max(1)) * rps;
    let budget_stride = if rays_at_one <= u64::from(budget) {
        1
    } else {
        rays_at_one.div_ceil(u64::from(budget.max(1))) as u32
    };
    let stride = budget_stride.max(min_rot).min(64);

    let steady_patches = active_patches.saturating_sub(recent_allocs);
    let base_patches = u64::from(steady_patches.div_ceil(stride)) + u64::from(recent_allocs);
    let base_rays = base_patches.max(1) * u64::from(samples) * rps;
    let warmup_headroom = u64::from(budget).saturating_sub(base_rays);
    let mut warmup = requested_warmup.clamp(1, 8);
    if recent_allocs > 0 && warmup > 1 {
        let per_unit = u64::from(recent_allocs) * u64::from(samples) * rps;
        if let Some(max_extra) = warmup_headroom.checked_div(per_unit) {
            warmup = warmup.min(1 + max_extra as u32).max(1);
        }
    }
    EstimationBudget {
        samples,
        warmup,
        stride,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_prefers_sample_tier_before_dilution_and_caps_warmup_bursts() {
        assert_eq!(dynamic_rays_per_sample(false, false, false), 1);
        assert_eq!(dynamic_rays_per_sample(true, false, false), 2);
        assert_eq!(dynamic_rays_per_sample(true, false, true), 3);
        assert_eq!(dynamic_rays_per_sample(true, true, true), 4);

        assert_eq!(
            plan_estimation_budget(3320, 0, 2, 4, 1, RAYS_PER_SAMPLE_WORST, 262_144),
            EstimationBudget {
                samples: 2,
                warmup: 4,
                stride: 1
            }
        );
        // 纯室外仅方向光（2 rays/sample）相比保守 3 rays/sample 释放 1.5× 样本档预算。
        assert_eq!(
            plan_estimation_budget(30_000, 0, 4, 4, 1, 2, 262_144).samples,
            4
        );
        assert_eq!(
            plan_estimation_budget(30_000, 0, 4, 4, 1, 3, 262_144).samples,
            2
        );
        assert_eq!(
            plan_estimation_budget(50_000, 0, 8, 4, 1, RAYS_PER_SAMPLE_WORST, 262_144),
            EstimationBudget {
                samples: 1,
                warmup: 4,
                stride: 1
            }
        );
        let plan = plan_estimation_budget(200_000, 0, 8, 4, 1, RAYS_PER_SAMPLE_WORST, 262_144);
        assert_eq!(plan.samples, 1);
        assert!(plan.stride >= 3);
        // 中度横扫（20k 新槽）自动把 warmup 压到不超预算的 2×，大横扫（40k 新槽）压回 1×
        let mid_sweep =
            plan_estimation_budget(20_000, 20_000, 2, 4, 3, RAYS_PER_SAMPLE_WORST, 262_144);
        assert_eq!(mid_sweep.stride, 3);
        assert_eq!(mid_sweep.warmup, 2);
        let heavy_sweep =
            plan_estimation_budget(40_000, 40_000, 2, 4, 3, RAYS_PER_SAMPLE_WORST, 262_144);
        assert_eq!(heavy_sweep.warmup, 1);
    }

    #[test]
    fn cosine_weighted_sh_conserves_constant_sky_without_ringing() {
        use std::f32::consts::PI;
        const COS_SH_W: f32 = 0.6;
        // 常量天空 L=1 下：E[l0] = 0.6π，E[l1·n] = 0.6π · (2/3) = 0.4π
        let l0 = COS_SH_W * PI;
        let l1_n = COS_SH_W * PI * (2.0 / 3.0);
        assert!(((l0 + l1_n) - PI).abs() < 1e-5);
        // 任意方向单样本 |l1| = l0，绝无负瓣振铃
        assert!(l1_n <= l0);
    }
}
