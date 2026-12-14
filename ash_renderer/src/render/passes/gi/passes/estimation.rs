//! 辐射估计（`estimation`）与多跳分配（`bounce_alloc`）录制束及射线预算规划。

use ash::{vk, Device};

use crate::render::core::binding::set_layout::DescSet;
use crate::render::core::record::compute::{ComputeHandles, Handoff};

/// 每条样本最坏要打几条射线：半球 1 + 重连接 0/1 + 自发光阴影 0/1。
pub const RAYS_PER_SAMPLE_WORST: u32 = 3;

/// estimation 的录制输入（GPU-driven Indirect Dispatch，读 `dispatch_args[0..3]`）。
#[derive(Clone, Copy)]
pub struct GiEstimationDraw {
    pub pass: ComputeHandles,
    pub dispatch_args_buf: vk::Buffer,
    pub frame_set: DescSet,
    pub gi_set: DescSet,
    pub instance_set: DescSet,
    pub ray_set: DescSet,
    pub shadow_set: DescSet,
    pub texture_set: DescSet,
}

impl GiEstimationDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        self.pass.record_indirect(
            device,
            cb,
            &[
                self.frame_set,
                self.gi_set,
                self.instance_set,
                self.ray_set,
                self.shadow_set,
                self.texture_set,
            ],
            &[],
            self.dispatch_args_buf,
            0,
            Handoff::ComputeReadWrite,
        );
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

#[must_use]
pub fn bounce_alloc_groups(capacity: u32) -> u32 {
    u64::from(capacity).div_ceil(64) as u32
}

/// 预算换算结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EstimationBudget {
    pub samples: u32,
    pub stride: u32,
}

/// 按"活跃 patch 数 × 样本档 × 每样本最坏射线数 ≤ budget"换算样本档；仍超则转帧稀释。
#[must_use]
pub fn plan_estimation_budget(
    active_patches: u32,
    requested_samples: u32,
    budget: u32,
) -> EstimationBudget {
    let mut samples = 1;
    for tier in [8u32, 4, 2, 1] {
        if tier > requested_samples {
            continue;
        }
        let rays =
            u64::from(active_patches.max(1)) * u64::from(tier) * u64::from(RAYS_PER_SAMPLE_WORST);
        if rays <= u64::from(budget) {
            samples = tier;
            break;
        }
    }
    let rays_at_one = u64::from(active_patches.max(1)) * u64::from(RAYS_PER_SAMPLE_WORST);
    let stride = if rays_at_one <= u64::from(budget) {
        1
    } else {
        (rays_at_one.div_ceil(u64::from(budget.max(1)))).min(64) as u32
    };
    EstimationBudget { samples, stride }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_prefers_sample_tier_before_dilution() {
        assert_eq!(
            plan_estimation_budget(3320, 2, 262_144),
            EstimationBudget { samples: 2, stride: 1 }
        );
        assert_eq!(
            plan_estimation_budget(50_000, 8, 262_144),
            EstimationBudget { samples: 1, stride: 1 }
        );
        let plan = plan_estimation_budget(200_000, 8, 262_144);
        assert_eq!(plan.samples, 1);
        assert!(plan.stride >= 3);
    }

    #[test]
    fn constant_sky_folds_to_pi_times_radiance() {
        use std::f32::consts::{PI, TAU};
        const SH_Y0: f32 = 0.282_094_79;
        const SH_Y1: f32 = 0.488_602_5;
        const FOLD_L0: f32 = 0.886_226_9;
        const FOLD_L1: f32 = 1.023_326_7;
        assert!((FOLD_L0 - PI * SH_Y0).abs() < 1e-6);
        assert!((FOLD_L1 - (TAU / 3.0) * SH_Y1).abs() < 1e-6);
        let stored_l0 = SH_Y0 * TAU * FOLD_L0;
        let stored_l1z = SH_Y1 * 0.5 * TAU * FOLD_L1;
        assert!(((stored_l0 + stored_l1z) - PI).abs() < 1e-4);
    }
}
