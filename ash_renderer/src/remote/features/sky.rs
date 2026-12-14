//! 程序化天空协议壳：`sky_set` / `sky_stats` / `sky_uniform`。

use ash_macros::system;
use bevy::{prelude::*, remote::BrpResult};
use serde_json::Value;

use crate::remote::common::params::{parse_params, port_err};
use crate::render::{apply_sky_settings, apply_sky_uniform, read_sky_stats};

#[system]
pub(crate) fn sky_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: serde_json::Map<String, Value> = parse_params(
        params,
        "params 缺失：需要 enabled/intensity/rayleigh/mie/ozone/… 之一",
    )?;
    apply_sky_settings(p, world).map_err(port_err)
}

#[system]
pub(crate) fn sky_stats(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    read_sky_stats(world).map_err(port_err)
}

#[system]
pub(crate) fn sky_uniform(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: serde_json::Map<String, Value> =
        parse_params(params, "params 缺失：需要 enabled（可选 color）")?;
    apply_sky_uniform(p, world).map_err(port_err)
}
