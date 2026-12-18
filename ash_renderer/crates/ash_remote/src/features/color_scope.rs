//! 颜色校验协议壳：`color_scope_set` / `color_scope_get`（薄 JSON 序列化器，业务与校验全在 `post_port`）。

use ash_macros::system;
use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use crate::common::params::{parse_params_or_default, port_err};
use ash_render_skeleton::post_config::{
    COLOR_SCOPE_AXIS_MIN_EV, COLOR_SCOPE_AXIS_SPAN_EV, COLOR_SCOPE_BINS_U32, COLOR_SCOPE_CBCR_EDGE,
    COLOR_SCOPE_STRIDE,
};
use ash_render_skeleton::post_port::{
    apply_color_scope_settings, read_color_scope_snapshot, ColorScopeDomainSnapshot,
    ColorScopeGetParams, ColorScopeReadSnapshot, ColorScopeSetParams,
};

#[system]
pub(crate) fn color_scope_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: ColorScopeSetParams = parse_params_or_default(params)?;
    let out = apply_color_scope_settings(p, world).map_err(port_err)?;
    Ok(json!({ "enabled": out.enabled, "once": out.once }))
}

#[system]
pub(crate) fn color_scope_get(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: ColorScopeGetParams = parse_params_or_default(params)?;
    let snap = read_color_scope_snapshot(p, world).map_err(port_err)?;
    Ok(snapshot_to_json(&snap))
}

fn snapshot_to_json(s: &ColorScopeReadSnapshot) -> Value {
    let mut out = json!({
        "magic_ok": s.magic_ok,
        "width": s.width,
        "height": s.height,
        "stride": s.stride,
        "bins_u32": s.bins_u32,
        "expected_bins_u32": COLOR_SCOPE_BINS_U32,
        "expected_stride": COLOR_SCOPE_STRIDE,
        "frame_index": s.frame_index,
        "frame_age": s.frame_age,
        "stale": s.stale,
        "exposure_state": s.exposure_state,
        "axis": {
            "a_b": {
                "kind": "log2_ev",
                "min": COLOR_SCOPE_AXIS_MIN_EV,
                "span": COLOR_SCOPE_AXIS_SPAN_EV,
                "bins": 256,
            },
            "c": { "kind": "srgb_unit", "min": 0.0, "span": 1.0, "bins": 256 },
            "cbcr": { "kind": "bt709_cbcr", "edge": COLOR_SCOPE_CBCR_EDGE },
        },
        "domains": {
            "a": domain_to_json(&s.domain_a),
            "b": domain_to_json(&s.domain_b),
            "c": domain_to_json(&s.domain_c),
        },
        "enabled": s.enabled,
        "once": s.once,
        "requested": s.requested,
        "slot": s.slot,
    });
    if let Some(cbcr) = &s.cbcr {
        out["cbcr"] = json!(cbcr);
    }
    out
}

fn domain_to_json(d: &ColorScopeDomainSnapshot) -> Value {
    json!({
        "axis": d.axis,
        "luma": d.luma,
        "rgb": [&d.rgb[0], &d.rgb[1], &d.rgb[2]],
        "counts": {
            "samples": d.counts.samples,
            "below": d.counts.below,
            "above": d.counts.above,
            "zero": d.counts.zero,
            "clip": d.counts.clip,
        },
        "ratios": {
            "below": d.ratios.map(|r| r.below),
            "above": d.ratios.map(|r| r.above),
            "zero": d.ratios.map(|r| r.zero),
            "clip": d.ratios.map(|r| r.clip),
        },
        "mean_axis": d.mean_axis,
    })
}
