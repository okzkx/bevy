//! 屏幕空间反射协议壳：`ssr_set` / `ssr_stats`。
//!
//! 只做 JSON 解析与错误映射，参数校验与 1/16 抽样回读收归 `render/passes/reflection/reflection_port.rs`。

use ash_macros::system;
use bevy::{prelude::*, remote::BrpResult};
use serde_json::Value;

use crate::remote::common::params::{parse_params_or_default, port_err};
use crate::render::{apply_ssr_settings, read_ssr_stats, SsrSetParams, SsrStatsParams};

#[system]
pub(crate) fn ssr_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: SsrSetParams = parse_params_or_default(params)?;
    apply_ssr_settings(p, world).map_err(port_err)
}

#[system]
pub(crate) fn ssr_stats(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: SsrStatsParams = parse_params_or_default(params)?;
    read_ssr_stats(p, world).map_err(port_err)
}
