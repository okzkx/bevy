//! 屏幕空间反射设置控制面：`apply_ssr_settings`（消费 `SSR_PARAM_RANGES` 唯一真源、原子写）。

use bevy::prelude::*;
use serde::Deserialize;

use crate::render::core::port_error::{port_res_mut as res_mut, PortError};
use crate::render::passes::reflection::config::{ReflectionSettings, SSR_PARAM_RANGES};

/// `ssr_set` 的可省字段（全缺省 = 报错；缺省字段保持当前值）。
#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct SsrSetParams {
    pub enabled: Option<bool>,
    pub steps: Option<u32>,
    pub max_distance_m: Option<f32>,
    pub thickness_m: Option<f32>,
    pub roughness_cutoff: Option<f32>,
    pub edge_fade: Option<f32>,
    pub intensity: Option<f32>,
    pub temporal: Option<bool>,
    pub temporal_weight: Option<f32>,
    /// 反射图分辨率除数：1 = 全分辨率，2 = 半分辨率，4 = 1/4 分辨率。
    pub scale: Option<u32>,
}

impl SsrSetParams {
    fn is_empty(&self) -> bool {
        self.enabled.is_none()
            && self.steps.is_none()
            && self.max_distance_m.is_none()
            && self.thickness_m.is_none()
            && self.roughness_cutoff.is_none()
            && self.edge_fade.is_none()
            && self.intensity.is_none()
            && self.temporal.is_none()
            && self.temporal_weight.is_none()
            && self.scale.is_none()
    }
}

/// `ash_renderer/ssr_set`：全量校验后原子写入 SSR 设置并返回生效后的完整设置。
///
/// # Errors
/// 字段全缺省、任一字段越界或非有限，或 `ReflectionSettings` 资源缺席。
pub fn apply_ssr_settings(
    p: SsrSetParams,
    world: &mut World,
) -> Result<ReflectionSettings, PortError> {
    if p.is_empty() {
        return Err(PortError::invalid_params(
            "params 缺失：需要 enabled / steps / max_distance_m / thickness_m / roughness_cutoff / edge_fade / intensity / temporal / temporal_weight / scale 之一",
        ));
    }

    // ---- 阶段 1：对照 SSR_PARAM_RANGES 全量校验（不碰 World）----
    let r = &SSR_PARAM_RANGES;
    if let Some(v) = p.steps
        && !r.steps_valid.contains(&v)
    {
        return Err(PortError::invalid_params("steps 需在 [1, 256] 内"));
    }
    if let Some(v) = p.max_distance_m
        && !(v.is_finite() && r.max_distance_valid.contains(&v))
    {
        return Err(PortError::invalid_params("max_distance_m 需在 [0.1, 200] 米内"));
    }
    if let Some(v) = p.thickness_m
        && !(v.is_finite() && r.thickness_valid.contains(&v))
    {
        return Err(PortError::invalid_params("thickness_m 需在 [0, 5] 米内"));
    }
    if let Some(v) = p.roughness_cutoff
        && !(v.is_finite() && r.roughness_cutoff.contains(&v))
    {
        return Err(PortError::invalid_params("roughness_cutoff 需在 [0, 1] 内"));
    }
    if let Some(v) = p.edge_fade
        && !(v.is_finite() && r.edge_fade_valid.contains(&v))
    {
        return Err(PortError::invalid_params("edge_fade 需在 [0, 1] 内"));
    }
    if let Some(v) = p.intensity
        && !(v.is_finite() && r.intensity_valid.contains(&v))
    {
        return Err(PortError::invalid_params("intensity 需在 [0, 4] 内"));
    }
    if let Some(v) = p.temporal_weight
        && !(v.is_finite() && r.temporal_weight.contains(&v))
    {
        return Err(PortError::invalid_params("temporal_weight 需在 [0, 0.995] 内"));
    }
    if let Some(v) = p.scale
        && !r.scale.contains(&v)
    {
        return Err(PortError::invalid_params(
            "scale 需在 [1, 4] 内（1 = 全分辨率，2 = 半分辨率）",
        ));
    }

    // ---- 阶段 2：原子提交 ----
    let mut settings = res_mut::<ReflectionSettings>(world)?;
    if let Some(v) = p.enabled {
        settings.enabled = v;
    }
    if let Some(v) = p.steps {
        settings.steps = v;
    }
    if let Some(v) = p.max_distance_m {
        settings.max_distance_m = v;
    }
    if let Some(v) = p.thickness_m {
        settings.thickness_m = v;
    }
    if let Some(v) = p.roughness_cutoff {
        settings.roughness_cutoff = v;
    }
    if let Some(v) = p.edge_fade {
        settings.edge_fade = v;
    }
    if let Some(v) = p.intensity {
        settings.intensity = v;
    }
    if let Some(v) = p.temporal {
        settings.temporal = v;
    }
    if let Some(v) = p.temporal_weight {
        settings.temporal_weight = v;
    }
    if let Some(v) = p.scale {
        settings.scale = v;
    }
    Ok(*settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_ssr_settings_rejects_out_of_range_atomically() {
        let mut world = World::new();
        let initial = ReflectionSettings::default();
        world.insert_resource(initial);

        let err = apply_ssr_settings(
            SsrSetParams {
                enabled: Some(false),
                steps: Some(64),
                scale: Some(8),
                ..Default::default()
            },
            &mut world,
        )
        .unwrap_err();
        assert!(matches!(err, PortError::InvalidParams(_)));
        assert_eq!(*world.resource::<ReflectionSettings>(), initial);
    }
}
