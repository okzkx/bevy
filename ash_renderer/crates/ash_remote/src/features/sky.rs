//! 程序化天空协议壳：`sky_set` / `sky_stats` / `sky_uniform`。
//!
//! 负责 JSON 参数解析与控制面快照序列化，核心校验与写入全部在 `ash_render_features::sky_port`。

use ash_macros::system;
use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use crate::common::params::{parse_params, port_err};
use ash_render_features::sky_port::{
    apply_sky_settings, apply_sky_uniform, read_sky_stats, SkySetParams, SkySettingsSnapshot,
    SkyUniformParams,
};

pub(crate) fn sky_snapshot_json(s: SkySettingsSnapshot) -> Value {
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
    let req: SkySetParams = parse_params(
        params,
        "params 缺失：需要 enabled/intensity/rayleigh/mie/ozone/… 之一",
    )?;
    let res = apply_sky_settings(req, world).map_err(port_err)?;
    Ok(json!({
        "applied": applied_sky_json(res.applied),
        "current": sky_snapshot_json(res.current),
    }))
}

#[system]
pub(crate) fn sky_stats(In(_params): In<Option<Value>>, world: &World) -> BrpResult {
    let snap = read_sky_stats(world).map_err(port_err)?;
    Ok(sky_snapshot_json(snap))
}

#[system]
pub(crate) fn sky_uniform(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let req: SkyUniformParams = parse_params(params, "params 缺失：需要 enabled（可选 color）")?;
    let res = apply_sky_uniform(req, world).map_err(port_err)?;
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
