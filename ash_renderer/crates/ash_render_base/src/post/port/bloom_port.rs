//! Bloom / Tonemap 强类型控制面：全量校验后原子写入 [`BloomSettings`]。

use bevy::prelude::World;
use serde::Deserialize;

use ash_render_core::core::port_error::{port_res_mut, PortError};

use super::super::config::{BloomSettings, TonemapCurve, POST_PARAM_RANGES};

/// `bloom_set` 的可省字段（全缺省 = 报错；缺省字段保持现值）。
#[derive(Clone, Debug, Default, Deserialize)]
pub struct BloomSetParams {
    pub enabled: Option<bool>,
    pub strength: Option<f32>,
    pub tonemap: Option<bool>,
    pub curve: Option<String>,
    pub gain: Option<f32>,
    pub tonemap_strength: Option<f32>,
}

impl BloomSetParams {
    fn is_empty(&self) -> bool {
        self.enabled.is_none()
            && self.strength.is_none()
            && self.tonemap.is_none()
            && self.curve.is_none()
            && self.gain.is_none()
            && self.tonemap_strength.is_none()
    }
}

/// `apply_bloom_settings` 返回的已生效字段与当前完整设置。
#[derive(Clone, Debug)]
pub struct BloomSetResult {
    pub applied_enabled: Option<bool>,
    pub applied_strength: Option<f32>,
    pub applied_tonemap: Option<bool>,
    pub applied_curve: Option<TonemapCurve>,
    pub applied_gain: Option<f32>,
    pub applied_tonemap_strength: Option<f32>,
    pub current: BloomSettings,
}

/// 原子校验并应用 Bloom / Tonemap 参数（任一字段非法绝不修改资源）。
///
/// # Errors
/// 全部字段缺省、任一数值非有限或越界、未知曲线名，或 `BloomSettings` 资源缺席。
pub fn apply_bloom_settings(
    p: BloomSetParams,
    world: &mut World,
) -> Result<BloomSetResult, PortError> {
    if p.is_empty() {
        return Err(PortError::invalid_params(
            "params 缺失：需要 enabled/strength/tonemap/curve/gain/tonemap_strength 之一",
        ));
    }

    // ---- 阶段 1：全量校验（不碰 World）----
    if let Some(v) = p.strength
        && !(v.is_finite() && v >= 0.0)
    {
        return Err(PortError::invalid_params("strength 须为非负有限值"));
    }
    let parsed_curve = match p.curve.as_deref() {
        Some(name) => Some(
            TonemapCurve::parse_name(name)
                .ok_or_else(|| PortError::invalid_params(format!("curve 未知值 '{name}'")))?,
        ),
        None => None,
    };
    if let Some(v) = p.gain
        && !(v.is_finite() && v > 0.0)
    {
        return Err(PortError::invalid_params("gain 须为正有限值"));
    }
    if let Some(v) = p.tonemap_strength
        && !(v.is_finite() && POST_PARAM_RANGES.tonemap_strength.contains(&v))
    {
        return Err(PortError::invalid_params("tonemap_strength 须为 0…=1 的有限值"));
    }

    // ---- 阶段 2：原子提交 ----
    let mut settings = port_res_mut::<BloomSettings>(world)?;
    if let Some(v) = p.enabled {
        settings.enabled = v;
    }
    if let Some(v) = p.strength {
        settings.strength = v;
    }
    if let Some(v) = p.tonemap {
        settings.tonemap = v;
    }
    if let Some(v) = parsed_curve {
        settings.curve = v;
    }
    if let Some(v) = p.gain {
        settings.gain = v;
    }
    if let Some(v) = p.tonemap_strength {
        settings.tonemap_strength = v;
    }
    Ok(BloomSetResult {
        applied_enabled: p.enabled,
        applied_strength: p.strength,
        applied_tonemap: p.tonemap,
        applied_curve: parsed_curve,
        applied_gain: p.gain,
        applied_tonemap_strength: p.tonemap_strength,
        current: *settings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bloom_port_rejects_invalid_and_nan_atomically() {
        let mut world = World::new();
        let initial = BloomSettings::default();
        world.insert_resource(initial);

        let err = apply_bloom_settings(
            BloomSetParams {
                enabled: Some(false),
                strength: Some(0.1),
                tonemap_strength: Some(f32::NAN),
                ..Default::default()
            },
            &mut world,
        )
        .unwrap_err();
        assert!(matches!(err, PortError::InvalidParams(_)));
        assert_eq!(*world.resource::<BloomSettings>(), initial);

        let err2 = apply_bloom_settings(
            BloomSetParams {
                enabled: Some(false),
                gain: Some(0.0),
                ..Default::default()
            },
            &mut world,
        )
        .unwrap_err();
        assert!(matches!(err2, PortError::InvalidParams(_)));
        assert_eq!(*world.resource::<BloomSettings>(), initial);

        let ok = apply_bloom_settings(
            BloomSetParams {
                enabled: Some(false),
                curve: Some("narkowicz".into()),
                tonemap_strength: Some(0.5),
                ..Default::default()
            },
            &mut world,
        )
        .unwrap();
        assert!(!ok.current.enabled);
        assert_eq!(ok.current.curve, TonemapCurve::Narkowicz);
        assert!((ok.current.tonemap_strength - 0.5).abs() < 1e-6);
    }
}
