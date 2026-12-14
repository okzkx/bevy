//! 环境光照（IBL）协议壳：`ibl_set` / `ibl_stats` / `ibl_census`。

use ash_macros::system;
use bevy::{prelude::*, remote::BrpResult};
use serde_json::Value;

use crate::remote::common::params::{parse_params, port_err};
use crate::render::{apply_ibl_settings, read_ibl_census, read_ibl_stats, IblCensusParams};

#[system]
pub(crate) fn ibl_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: serde_json::Map<String, Value> = parse_params(
        params,
        "params 缺失：需要 enabled/intensity/diffuse_mode 之一",
    )?;
    apply_ibl_settings(p, world).map_err(port_err)
}

#[system]
pub(crate) fn ibl_stats(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    read_ibl_stats(world).map_err(port_err)
}

#[system]
pub(crate) fn ibl_census(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: IblCensusParams = parse_params(params, "params 缺失：需要对象（mip 可选）")?;
    read_ibl_census(p, world).map_err(port_err)
}
