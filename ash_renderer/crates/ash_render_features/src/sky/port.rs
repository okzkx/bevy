//! 程序化天空控制面：强类型端口结构 + `PortError`（零 `serde_json`、全量校验后原子写入）。

use bevy::prelude::*;
use serde::Deserialize;

use ash_render_core::core::port_error::{port_res as res, port_res_mut as res_mut, PortError};

use super::config::{SkySettings, SKY_PARAM_RANGES};

/// `ash_renderer/sky_set` 的强类型入参（全部可省，缺省不动）。
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SkySetParams {
    pub enabled: Option<bool>,
    pub intensity: Option<f32>,
    pub planet_radius: Option<f32>,
    pub atmosphere_height: Option<f32>,
    pub rayleigh: Option<[f32; 3]>,
    pub rayleigh_scale_height: Option<f32>,
    pub mie: Option<f32>,
    pub mie_scale_height: Option<f32>,
    pub mie_anisotropy: Option<f32>,
    pub ozone: Option<[f32; 3]>,
    pub ozone_center: Option<f32>,
    pub ozone_width: Option<f32>,
    pub ground_albedo: Option<[f32; 3]>,
    pub sun_gain: Option<f32>,
    pub sun_radius: Option<f32>,
}

impl SkySetParams {
    fn is_empty(&self) -> bool {
        self.enabled.is_none()
            && self.intensity.is_none()
            && self.planet_radius.is_none()
            && self.atmosphere_height.is_none()
            && self.rayleigh.is_none()
            && self.rayleigh_scale_height.is_none()
            && self.mie.is_none()
            && self.mie_scale_height.is_none()
            && self.mie_anisotropy.is_none()
            && self.ozone.is_none()
            && self.ozone_center.is_none()
            && self.ozone_width.is_none()
            && self.ground_albedo.is_none()
            && self.sun_gain.is_none()
            && self.sun_radius.is_none()
    }
}

/// 天空参数现值快照（`sky_set` 回显与 `sky_stats` 共用，完整含 `uniform_*` 自检状态）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkySettingsSnapshot {
    pub enabled: bool,
    pub intensity: f32,
    pub planet_radius: f32,
    pub atmosphere_height: f32,
    pub rayleigh: [f32; 3],
    pub rayleigh_scale_height: f32,
    pub mie: f32,
    pub mie_scale_height: f32,
    pub mie_anisotropy: f32,
    pub ozone: [f32; 3],
    pub ozone_center: f32,
    pub ozone_width: f32,
    pub ground_albedo: [f32; 3],
    pub sun_gain: f32,
    pub sun_radius: f32,
    pub uniform_enabled: bool,
    pub uniform_radiance: [f32; 3],
}

impl SkySettingsSnapshot {
    #[must_use]
    pub fn from_settings(sky: &SkySettings) -> Self {
        Self {
            enabled: sky.enabled,
            intensity: sky.intensity,
            planet_radius: sky.planet_radius,
            atmosphere_height: sky.atmosphere_height,
            rayleigh: sky.rayleigh_scattering,
            rayleigh_scale_height: sky.rayleigh_scale_height,
            mie: sky.mie_scattering,
            mie_scale_height: sky.mie_scale_height,
            mie_anisotropy: sky.mie_anisotropy,
            ozone: sky.ozone_absorption,
            ozone_center: sky.ozone_center,
            ozone_width: sky.ozone_width,
            ground_albedo: sky.ground_albedo,
            sun_gain: sky.sun_gain,
            sun_radius: sky.sun_radius,
            uniform_enabled: sky.uniform_enabled,
            uniform_radiance: sky.uniform_radiance,
        }
    }
}

/// `apply_sky_settings` 强类型回显。
#[derive(Clone, Copy, Debug)]
pub struct SkySetResult {
    pub applied: SkySetParams,
    pub current: SkySettingsSnapshot,
}

/// `ash_renderer/sky_uniform` 的强类型入参。
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SkyUniformParams {
    pub enabled: Option<bool>,
    pub color: Option<[f32; 3]>,
}

/// `apply_sky_uniform` 强类型回显。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkyUniformResult {
    pub applied: SkyUniformParams,
    pub uniform_enabled: bool,
    pub uniform_radiance: [f32; 3],
}

fn validate_f32(
    val: Option<f32>,
    key: &str,
    name: &str,
    ok: impl Fn(f32) -> bool,
    rule: &str,
) -> Result<(), PortError> {
    let Some(f) = val else {
        return Ok(());
    };
    if !f.is_finite() {
        return Err(PortError::invalid_params(format!(
            "{name}（{key}）须为有限值"
        )));
    }
    if !ok(f) {
        return Err(PortError::invalid_params(format!("{name}（{key}）{rule}")));
    }
    Ok(())
}

/// 统一的三分量非负有限校验（`rayleigh`/`ozone`/`ground_albedo`/`sky_uniform.color` 共用）。
fn validate_rgb(val: Option<[f32; 3]>, key: &str, name: &str) -> Result<(), PortError> {
    let Some(rgb) = val else {
        return Ok(());
    };
    for (i, c) in rgb.into_iter().enumerate() {
        if !c.is_finite() || c < 0.0 {
            return Err(PortError::invalid_params(format!(
                "{name}（{key}）[{i}] 须为非负有限值"
            )));
        }
    }
    Ok(())
}

/// `ash_renderer/sky_set`：原子校验并更新物理天空参数。
///
/// 先校验全部给定字段，任一非法则原样报错且**零部分写入**。
///
/// # Errors
/// 字段全空、任一数值非有限或越界，或 `SkySettings` 资源缺席。
pub fn apply_sky_settings(
    p: SkySetParams,
    world: &mut World,
) -> Result<SkySetResult, PortError> {
    if p.is_empty() {
        return Err(PortError::invalid_params(
            "无有效字段（enabled/intensity/rayleigh/mie/ozone/… 任一）",
        ));
    }

    // ---- 阶段 1：全量校验 ----
    let g_max = SKY_PARAM_RANGES.mie_anisotropy_open_abs_max;
    let sun_max = SKY_PARAM_RANGES.sun_radius_max_rad;
    validate_f32(
        p.intensity,
        "intensity",
        "天空亮度倍数",
        |v| v >= 0.0,
        "须为非负有限值",
    )?;
    validate_f32(
        p.planet_radius,
        "planet_radius",
        "行星半径",
        |v| v > 0.0,
        "须为正有限值",
    )?;
    validate_f32(
        p.atmosphere_height,
        "atmosphere_height",
        "大气壳厚度",
        |v| v > 0.0,
        "须为正有限值",
    )?;
    validate_rgb(p.rayleigh, "rayleigh", "瑞利散射系数")?;
    validate_f32(
        p.rayleigh_scale_height,
        "rayleigh_scale_height",
        "瑞利标高",
        |v| v > 0.0,
        "须为正有限值",
    )?;
    validate_f32(
        p.mie,
        "mie",
        "米氏散射系数",
        |v| v >= 0.0,
        "须为非负有限值",
    )?;
    validate_f32(
        p.mie_scale_height,
        "mie_scale_height",
        "米氏标高",
        |v| v > 0.0,
        "须为正有限值",
    )?;
    validate_f32(
        p.mie_anisotropy,
        "mie_anisotropy",
        "米氏各向异性 g",
        |v| v > -g_max && v < g_max,
        "须落在 (-1, 1)",
    )?;
    validate_rgb(p.ozone, "ozone", "臭氧吸收系数")?;
    validate_f32(
        p.ozone_center,
        "ozone_center",
        "臭氧层中心高度",
        |v| v >= 0.0,
        "须为非负有限值",
    )?;
    validate_f32(
        p.ozone_width,
        "ozone_width",
        "臭氧层全宽",
        |v| v > 0.0,
        "须为正有限值",
    )?;
    validate_rgb(p.ground_albedo, "ground_albedo", "地面反照率")?;
    validate_f32(
        p.sun_gain,
        "sun_gain",
        "太阳圆盘增益",
        |v| v >= 0.0,
        "须为非负有限值",
    )?;
    validate_f32(
        p.sun_radius,
        "sun_radius",
        "太阳角半径",
        |v| v > 0.0 && v < sun_max,
        "须落在 (0, π/2)",
    )?;

    // ---- 阶段 2：原子提交 ----
    let mut sky = res_mut::<SkySettings>(world)?;
    if let Some(v) = p.enabled {
        sky.enabled = v;
    }
    if let Some(v) = p.intensity {
        sky.intensity = v;
    }
    if let Some(v) = p.planet_radius {
        sky.planet_radius = v;
    }
    if let Some(v) = p.atmosphere_height {
        sky.atmosphere_height = v;
    }
    if let Some(v) = p.rayleigh {
        sky.rayleigh_scattering = v;
    }
    if let Some(v) = p.rayleigh_scale_height {
        sky.rayleigh_scale_height = v;
    }
    if let Some(v) = p.mie {
        sky.mie_scattering = v;
    }
    if let Some(v) = p.mie_scale_height {
        sky.mie_scale_height = v;
    }
    if let Some(v) = p.mie_anisotropy {
        sky.mie_anisotropy = v;
    }
    if let Some(v) = p.ozone {
        sky.ozone_absorption = v;
    }
    if let Some(v) = p.ozone_center {
        sky.ozone_center = v;
    }
    if let Some(v) = p.ozone_width {
        sky.ozone_width = v;
    }
    if let Some(v) = p.ground_albedo {
        sky.ground_albedo = v;
    }
    if let Some(v) = p.sun_gain {
        sky.sun_gain = v;
    }
    if let Some(v) = p.sun_radius {
        sky.sun_radius = v;
    }

    Ok(SkySetResult {
        applied: p,
        current: SkySettingsSnapshot::from_settings(&sky),
    })
}

/// `ash_renderer/sky_stats`：当前天空参数只读回显（含 `uniform_enabled`/`uniform_radiance`）。
///
/// # Errors
/// `SkySettings` 资源缺席。
pub fn read_sky_stats(world: &World) -> Result<SkySettingsSnapshot, PortError> {
    Ok(SkySettingsSnapshot::from_settings(res::<SkySettings>(
        world,
    )?))
}

/// `ash_renderer/sky_uniform`：常量天空开关（自检专用，先校验后原子提交）。
///
/// # Errors
/// 字段全空、`color` 含负值或非有限值，或 `SkySettings` 资源缺席。
pub fn apply_sky_uniform(
    p: SkyUniformParams,
    world: &mut World,
) -> Result<SkyUniformResult, PortError> {
    if p.enabled.is_none() && p.color.is_none() {
        return Err(PortError::invalid_params("无有效字段（enabled/color 任一）"));
    }
    validate_rgb(p.color, "color", "常量天空颜色")?;

    let mut sky = res_mut::<SkySettings>(world)?;
    if let Some(rgb) = p.color {
        sky.uniform_radiance = rgb;
    }
    if let Some(enabled) = p.enabled {
        sky.uniform_enabled = enabled;
    }
    Ok(SkyUniformResult {
        applied: p,
        uniform_enabled: sky.uniform_enabled,
        uniform_radiance: sky.uniform_radiance,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_sky_settings_is_atomic_on_later_field_error() {
        let mut world = World::new();
        let initial = SkySettings::default();
        world.insert_resource(initial);

        // 前置字段合法，但末字段 sun_radius 越界：整批拒绝，全部字段保持初值
        let err = apply_sky_settings(
            SkySetParams {
                enabled: Some(false),
                intensity: Some(5.0),
                rayleigh: Some([1e-5, 2e-5, 3e-5]),
                sun_radius: Some(2.0), // > π/2
                ..Default::default()
            },
            &mut world,
        )
        .unwrap_err();
        assert!(matches!(err, PortError::InvalidParams(_)));
        assert_eq!(*world.resource::<SkySettings>(), initial);

        // 负 RGB 同样原子拒绝
        let err = apply_sky_settings(
            SkySetParams {
                intensity: Some(4.0),
                ground_albedo: Some([0.1, -0.01, 0.2]),
                ..Default::default()
            },
            &mut world,
        )
        .unwrap_err();
        assert!(matches!(err, PortError::InvalidParams(_)));
        assert_eq!(*world.resource::<SkySettings>(), initial);

        // 全部合法时一次性生效
        let res = apply_sky_settings(
            SkySetParams {
                enabled: Some(false),
                intensity: Some(3.5),
                sun_radius: Some(0.02),
                ..Default::default()
            },
            &mut world,
        )
        .unwrap();
        assert!(!res.current.enabled);
        assert_eq!(res.current.intensity, 3.5);
        assert_eq!(res.current.sun_radius, 0.02);
    }

    #[test]
    fn sky_stats_echoes_uniform_fields_and_uniform_is_atomic() {
        let mut world = World::new();
        world.insert_resource(SkySettings::default());

        // enabled 合法但 color 非法：均不写入
        assert!(apply_sky_uniform(
            SkyUniformParams {
                enabled: Some(true),
                color: Some([1.0, f32::NAN, 1.0]),
            },
            &mut world,
        )
        .is_err());
        let snap = read_sky_stats(&world).unwrap();
        assert!(!snap.uniform_enabled);
        assert_eq!(snap.uniform_radiance, [0.0; 3]);

        // 合法写入后 sky_stats 完整回显
        apply_sky_uniform(
            SkyUniformParams {
                enabled: Some(true),
                color: Some([1.0, 2.0, 3.0]),
            },
            &mut world,
        )
        .unwrap();
        let snap = read_sky_stats(&world).unwrap();
        assert!(snap.uniform_enabled);
        assert_eq!(snap.uniform_radiance, [1.0, 2.0, 3.0]);
    }
}
