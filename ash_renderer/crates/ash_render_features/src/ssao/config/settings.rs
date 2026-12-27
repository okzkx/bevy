//! SSAO 设置与参数校验单一真源：BRP `ssao_set` 与 egui「环境光遮蔽」页共用本模块的
//! 结构体、范围常量与原子校验逻辑。

use std::ops::RangeInclusive;

use bevy::prelude::Resource;

/// `radius_m` 合法上界（米，下界严格大于 0）。
pub const SSAO_RADIUS_MAX: f32 = 10.0;
/// `bias` 合法范围（米）。
pub const SSAO_BIAS_RANGE: RangeInclusive<f32> = 0.0..=1.0;
/// `intensity` 合法范围。
pub const SSAO_INTENSITY_RANGE: RangeInclusive<f32> = 0.0..=4.0;
/// `steps` 合法范围（每方向步数）。
pub const SSAO_STEPS_RANGE: RangeInclusive<u32> = 1..=16;
/// `direct_ao_strength` 合法范围（直接局部光接触缝压实强度）。
pub const SSAO_DIRECT_STRENGTH_RANGE: RangeInclusive<f32> = 0.0..=1.0;

/// UI 滑杆常用区间（合法域的显式子集，供 egui 滑杆与 BRP 共用同一真源）。
pub const SSAO_UI_RADIUS_RANGE: RangeInclusive<f32> = 0.05..=2.0;
pub const SSAO_UI_BIAS_RANGE: RangeInclusive<f32> = 0.0..=0.2;
pub const SSAO_UI_INTENSITY_RANGE: RangeInclusive<f32> = 0.0..=2.0;

/// SSAO 参数范围唯一真源（聚合结构，与 `GI_PARAM_RANGES`/`SSR_PARAM_RANGES` 同范式）。
pub struct SsaoParamRanges {
    pub radius_max: f32,
    pub radius_ui: RangeInclusive<f32>,
    pub bias_valid: RangeInclusive<f32>,
    pub bias_ui: RangeInclusive<f32>,
    pub intensity_valid: RangeInclusive<f32>,
    pub intensity_ui: RangeInclusive<f32>,
    pub steps: RangeInclusive<u32>,
    pub direct_ao_strength: RangeInclusive<f32>,
}

/// SSAO 参数范围常量表。
pub const SSAO_PARAM_RANGES: SsaoParamRanges = SsaoParamRanges {
    radius_max: SSAO_RADIUS_MAX,
    radius_ui: SSAO_UI_RADIUS_RANGE,
    bias_valid: SSAO_BIAS_RANGE,
    bias_ui: SSAO_UI_BIAS_RANGE,
    intensity_valid: SSAO_INTENSITY_RANGE,
    intensity_ui: SSAO_UI_INTENSITY_RANGE,
    steps: SSAO_STEPS_RANGE,
    direct_ao_strength: SSAO_DIRECT_STRENGTH_RANGE,
};

/// SSAO 设置（BRP `ssao_set` 与 overlay 面板共用同一份）。
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct SsaoSettings {
    /// 总开关。默认开；关档时画面与没接 SSAO 逐字节一致。
    pub enabled: bool,
    /// 采样半球半径（米），世界空间尺度。
    pub radius_m: f32,
    /// 深度偏置（米）：比这更近的遮挡算自遮挡，忽略。
    pub bias: f32,
    /// 强度：`ao = saturate(1.0 - intensity * occlusion)`。
    pub intensity: f32,
    /// 半球内的步数（4 个方向 × steps 个样本）。默认 3（12 样本）。
    pub steps: u32,
    /// 全分辨率诊断模式：AO 直接按全分辨率算、跳过上采样。
    pub full_res: bool,
    /// 冻结旋转核（诊断）：所有像素用同一相位，把上采样误差与 IGN 抖动分开。
    pub freeze_rotation: bool,
    /// 直接局部光 SSAO 接触缝压实强度（0 = 关，默认 0.35 柔和压实无影点光接触缝）。
    pub direct_ao_strength: f32,
}

impl Default for SsaoSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            radius_m: 0.5,
            bias: 0.02,
            intensity: 1.0,
            steps: 3,
            full_res: false,
            freeze_rotation: false,
            direct_ao_strength: 0.35,
        }
    }
}

/// SSAO 部分更新补丁（缺省字段保持现值）。
#[derive(Default, Clone, Copy, Debug)]
pub struct SsaoSettingsPatch {
    pub enabled: Option<bool>,
    pub radius_m: Option<f32>,
    pub bias: Option<f32>,
    pub intensity: Option<f32>,
    pub steps: Option<u32>,
    pub full_res: Option<bool>,
    pub freeze_rotation: Option<bool>,
    pub direct_ao_strength: Option<f32>,
}

impl SsaoSettingsPatch {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.enabled.is_none()
            && self.radius_m.is_none()
            && self.bias.is_none()
            && self.intensity.is_none()
            && self.steps.is_none()
            && self.full_res.is_none()
            && self.freeze_rotation.is_none()
            && self.direct_ao_strength.is_none()
    }

    /// 校验补丁非空且全部字段处于合法区间（纯只读，校验失败不触碰资源脏标）。
    ///
    /// # Errors
    /// 字段全缺省或任一字段越界时返回错误说明。
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.is_empty() {
            return Err(
                "params 缺失：需要 enabled / radius_m / bias / intensity / steps / full_res / freeze_rotation / direct_ao_strength 之一",
            );
        }
        let r = &SSAO_PARAM_RANGES;
        if let Some(v) = self.radius_m
            && !(v.is_finite() && v > 0.0 && v <= r.radius_max)
        {
            return Err("radius_m 需在 (0, 10] 米内");
        }
        if let Some(v) = self.bias
            && !(v.is_finite() && r.bias_valid.contains(&v))
        {
            return Err("bias 需在 [0, 1] 米内");
        }
        if let Some(v) = self.intensity
            && !(v.is_finite() && r.intensity_valid.contains(&v))
        {
            return Err("intensity 需在 [0, 4] 内");
        }
        if let Some(v) = self.steps
            && !r.steps.contains(&v)
        {
            return Err("steps 需在 [1, 16] 内");
        }
        if let Some(v) = self.direct_ao_strength
            && !(v.is_finite() && r.direct_ao_strength.contains(&v))
        {
            return Err("direct_ao_strength 需在 [0, 1] 内");
        }
        Ok(())
    }
}

impl SsaoSettings {
    /// 原子应用参数补丁：先全量校验再落值，越界整体拒绝不留半套状态。
    ///
    /// # Errors
    /// 字段全缺省或任一字段越界时返回错误说明。
    pub fn apply_patch(&mut self, patch: SsaoSettingsPatch) -> Result<(), &'static str> {
        patch.validate()?;
        if let Some(v) = patch.enabled {
            self.enabled = v;
        }
        if let Some(v) = patch.radius_m {
            self.radius_m = v;
        }
        if let Some(v) = patch.bias {
            self.bias = v;
        }
        if let Some(v) = patch.intensity {
            self.intensity = v;
        }
        if let Some(v) = patch.steps {
            self.steps = v;
        }
        if let Some(v) = patch.full_res {
            self.full_res = v;
        }
        if let Some(v) = patch.freeze_rotation {
            self.freeze_rotation = v;
        }
        if let Some(v) = patch.direct_ao_strength {
            self.direct_ao_strength = v;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_patch_rejects_out_of_range_atomically() {
        let mut settings = SsaoSettings::default();
        let err = settings
            .apply_patch(SsaoSettingsPatch {
                enabled: Some(false),
                radius_m: Some(20.0),
                ..Default::default()
            })
            .unwrap_err();
        assert!(err.contains("radius_m"));
        assert!(settings.enabled, "越界失败时不得半途改写其它字段");
    }

    #[test]
    fn ui_ranges_stay_inside_valid_bounds() {
        let r = &SSAO_PARAM_RANGES;
        assert!(*r.radius_ui.start() > 0.0);
        assert!(*r.radius_ui.end() <= r.radius_max);
        assert!(r.bias_valid.contains(r.bias_ui.start()));
        assert!(r.bias_valid.contains(r.bias_ui.end()));
        assert!(r.intensity_valid.contains(r.intensity_ui.start()));
        assert!(r.intensity_valid.contains(r.intensity_ui.end()));
    }

    #[test]
    fn direct_ao_strength_defaults_updates_and_rejects_out_of_range() {
        let mut settings = SsaoSettings::default();
        assert!((settings.direct_ao_strength - 0.35).abs() < 1e-6);
        settings
            .apply_patch(SsaoSettingsPatch {
                direct_ao_strength: Some(0.5),
                ..Default::default()
            })
            .expect("合法范围应通过");
        assert!((settings.direct_ao_strength - 0.5).abs() < 1e-6);
        for bad in [-0.01, 1.01, f32::NAN, f32::INFINITY] {
            let err = settings
                .apply_patch(SsaoSettingsPatch {
                    direct_ao_strength: Some(bad),
                    ..Default::default()
                })
                .unwrap_err();
            assert!(err.contains("direct_ao_strength"));
        }
        assert!((settings.direct_ao_strength - 0.5).abs() < 1e-6);
    }
}
