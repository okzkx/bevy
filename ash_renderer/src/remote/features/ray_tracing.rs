//! 光线求交协议壳：`ray_tracing_set` / `ray_tracing_stats` / `ray_tracing_dump` / `ray_tracing_census`。

use ash_macros::system;
use bevy::{prelude::*, remote::BrpResult};
use serde_json::Value;

use crate::remote::common::params::{parse_params, parse_params_or_default, port_err};
use crate::render::{
    apply_ray_tracing_settings, read_ray_tracing_census, read_ray_tracing_dump,
    read_ray_tracing_stats, RayTracingCensusParams, RayTracingDumpParams, RayTracingSetParams,
};

#[system]
pub(crate) fn ray_tracing_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: RayTracingSetParams =
        parse_params(params, "params 缺失：需要 enabled（可选 view 0|1|2）")?;
    apply_ray_tracing_settings(p, world).map_err(port_err)
}

#[system]
pub(crate) fn ray_tracing_stats(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    read_ray_tracing_stats(world).map_err(port_err)
}

#[system]
pub(crate) fn ray_tracing_dump(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: RayTracingDumpParams = parse_params(params, "params 缺失：需要 path（写 .ppm）")?;
    read_ray_tracing_dump(p, world).map_err(port_err)
}

#[system]
pub(crate) fn ray_tracing_census(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: RayTracingCensusParams = parse_params_or_default(params)?;
    read_ray_tracing_census(p, world).map_err(port_err)
}
