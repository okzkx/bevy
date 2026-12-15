//! 程序化天空协议壳：`sky_set` / `sky_stats` / `sky_uniform`。
//!
//! 仅负责 JSON 参数解包与强类型控制面快照序列化，核心校验与写入全部在 `render::passes::sky::port`。

use ash_macros::system;
use bevy::{
    prelude::*,
    remote::{BrpError, BrpResult},
};
use serde_json::{json, Value};

use crate::remote::common::params::{invalid_params, parse_params, port_err};
use crate::render::sky_port::{
    apply_sky_settings, apply_sky_uniform, read_sky_stats, SkySetParams, SkySettingsSnapshot,
    SkyUniformParams,
};

fn opt_f32(
    p: &serde_json::Map<String, Value>,
    key: &str,
    name: &str,
) -> Result<Option<f32>, BrpError> {
    let Some(v) = p.get(key) else {
        return Ok(None);
    };
    let f = v
        .as_f64()
        .ok_or_else(|| invalid_params(format!("{name}（{key}）非数值")))? as f32;
    Ok(Some(f))
}

fn opt_rgb(
    p: &serde_json::Map<String, Value>,
    key: &str,
    name: &str,
) -> Result<Option<[f32; 3]>, BrpError> {
    let Some(v) = p.get(key) else {
        return Ok(None);
    };
    let arr = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(|| invalid_params(format!("{name}（{key}）需要长度 3 的数组")))?;
    let mut rgb = [0.0f32; 3];
    for (i, c) in arr.iter().enumerate() {
        rgb[i] = c
            .as_f64()
            .ok_or_else(|| invalid_params(format!("{name}（{key}）[{i}] 非数值")))?
            as f32;
    }
    Ok(Some(rgb))
}

fn snapshot_json(s: SkySettingsSnapshot) -> Value {
    json!({
        "enabled": s.enabled,
        "intensity": s.intensity,
        "planet_radius": s.planet_radius,
        "atmosphere_height": s.atmosphere_height,
        "rayleigh": s.rayleigh,
        "rayleigh_scale_height": s.rayleigh_scale_height,
        "mie": s.mie,
        "mie_scale_height": s.mie_scale_height,
        "mie_anisotropy": s.mie_anisotropy,
        "ozone": s.ozone,
        "ozone_center": s.ozone_center,
        "ozone_width": s.ozone_width,
        "ground_albedo": s.ground_albedo,
        "sun_gain": s.sun_gain,
        "sun_radius": s.sun_radius,
        "uniform_enabled": s.uniform_enabled,
        "uniform_radiance": s.uniform_radiance,
    })
}

fn applied_sky_json(a: SkySetParams) -> Value {
    let mut echo = serde_json::Map::new();
    macro_rules! push_opt {
        ($field:ident, $key:expr) => {
            if let Some(v) = a.$field {
                echo.insert($key.to_owned(), json!(v));
            }
        };
    }
    push_opt!(enabled, "enabled");
    push_opt!(intensity, "intensity");
    push_opt!(planet_radius, "planet_radius");
    push_opt!(atmosphere_height, "atmosphere_height");
    push_opt!(rayleigh, "rayleigh");
    push_opt!(rayleigh_scale_height, "rayleigh_scale_height");
    push_opt!(mie, "mie");
    push_opt!(mie_scale_height, "mie_scale_height");
    push_opt!(mie_anisotropy, "mie_anisotropy");
    push_opt!(ozone, "ozone");
    push_opt!(ozone_center, "ozone_center");
    push_opt!(ozone_width, "ozone_width");
    push_opt!(ground_albedo, "ground_albedo");
    push_opt!(sun_gain, "sun_gain");
    push_opt!(sun_radius, "sun_radius");
    Value::Object(echo)
}

#[system]
pub(crate) fn sky_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: serde_json::Map<String, Value> = parse_params(
        params,
        "params 缺失：需要 enabled/intensity/rayleigh/mie/ozone/… 之一",
    )?;
    let enabled = match p.get("enabled") {
        Some(v) => Some(v.as_bool().ok_or_else(|| invalid_params("enabled 非布尔"))?),
        None => None,
    };
    let req = SkySetParams {
        enabled,
        intensity: opt_f32(&p, "intensity", "天空亮度倍数")?,
        planet_radius: opt_f32(&p, "planet_radius", "行星半径")?,
        atmosphere_height: opt_f32(&p, "atmosphere_height", "大气壳厚度")?,
        rayleigh: opt_rgb(&p, "rayleigh", "瑞利散射系数")?,
        rayleigh_scale_height: opt_f32(&p, "rayleigh_scale_height", "瑞利标高")?,
        mie: opt_f32(&p, "mie", "米氏散射系数")?,
        mie_scale_height: opt_f32(&p, "mie_scale_height", "米氏标高")?,
        mie_anisotropy: opt_f32(&p, "mie_anisotropy", "米氏各向异性 g")?,
        ozone: opt_rgb(&p, "ozone", "臭氧吸收系数")?,
        ozone_center: opt_f32(&p, "ozone_center", "臭氧层中心高度")?,
        ozone_width: opt_f32(&p, "ozone_width", "臭氧层全宽")?,
        ground_albedo: opt_rgb(&p, "ground_albedo", "地面反照率")?,
        sun_gain: opt_f32(&p, "sun_gain", "太阳圆盘增益")?,
        sun_radius: opt_f32(&p, "sun_radius", "太阳角半径")?,
    };
    let res = apply_sky_settings(req, world).map_err(port_err)?;
    Ok(json!({
        "applied": applied_sky_json(res.applied),
        "current": snapshot_json(res.current),
    }))
}

#[system]
pub(crate) fn sky_stats(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let snap = read_sky_stats(world).map_err(port_err)?;
    Ok(snapshot_json(snap))
}

#[system]
pub(crate) fn sky_uniform(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: serde_json::Map<String, Value> =
        parse_params(params, "params 缺失：需要 enabled（可选 color）")?;
    let color = opt_rgb(&p, "color", "常量天空颜色")?;
    let enabled = match p.get("enabled") {
        Some(v) => Some(v.as_bool().ok_or_else(|| invalid_params("enabled 非布尔"))?),
        None => None,
    };
    let res = apply_sky_uniform(SkyUniformParams { enabled, color }, world).map_err(port_err)?;
    let mut applied = serde_json::Map::new();
    if let Some(c) = res.applied.color {
        applied.insert("color".to_owned(), json!(c));
    }
    if let Some(e) = res.applied.enabled {
        applied.insert("enabled".to_owned(), json!(e));
    }
    Ok(json!({
        "applied": Value::Object(applied),
        "uniform_enabled": res.uniform_enabled,
        "uniform_radiance": res.uniform_radiance,
    }))
}
