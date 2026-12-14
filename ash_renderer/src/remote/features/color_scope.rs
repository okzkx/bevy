//! 颜色校验协议壳：`color_scope_set` / `color_scope_get`。

use ash_macros::system;
use bevy::{prelude::*, remote::BrpResult};
use serde_json::Value;

use crate::remote::common::params::{parse_params_or_default, port_err};
use crate::render::{
    apply_color_scope_settings, read_color_scope_snapshot, ColorScopeGetParams, ColorScopeSetParams,
};

#[system]
pub(crate) fn color_scope_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: ColorScopeSetParams = parse_params_or_default(params)?;
    apply_color_scope_settings(p, world).map_err(port_err)
}

#[system]
pub(crate) fn color_scope_get(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: ColorScopeGetParams = parse_params_or_default(params)?;
    read_color_scope_snapshot(p, world).map_err(port_err)
}
