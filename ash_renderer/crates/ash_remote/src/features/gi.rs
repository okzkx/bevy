//! 表面缓存 GI 协议壳：`gi_set` / `gi_stats` / `gi_dump` / `scgi_stats` /
//! `scgi_low_probe` / `gi_census` / `gi_estimate_probe`。
//!
//! 本模块只做 JSON 参数解析、调用 `render` 暴露的 GI 控制面与错误映射，不再直接 import
//! `Context`、`SurfaceCacheTable`、`ScgiTargets`、`readback_*` 或任何 GI 内部布局常量。

use ash_macros::system;
use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::Value;

use crate::common::params::{
    invalid_params, parse_params, parse_params_or_default, port_err,
};
use ash_render_features::gi_port::{
    apply_gi_settings, read_gi_census, read_gi_estimate_probe, read_gi_stats, read_scgi_low_probe,
    read_scgi_stats, GiCensusParams, GiEstimateProbeParams, GiSetParams, ScgiLowProbeParams,
    ScgiStatsParams,
};
use ash_render_core::{PortError, ProbeGBufferTargets};
use ash_render_base::{GBufferGpu, PostGpu};
use ash_render_features::GiSettings;

/// `gi_dump` 参数：`path` 必填；`slot` 可选（帧槽 0/1）。
#[derive(serde::Deserialize)]
struct GiDumpParams {
    path: String,
    #[serde(default)]
    slot: Option<u32>,
}

/// `ash_renderer/gi_set`：写 GI 开关、画质档位、视图、估计/滤波参数与关态 Volume 规格。
#[system]
pub(crate) fn gi_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: GiSetParams = parse_params_or_default(params)?;
    apply_gi_settings(p, world).map_err(port_err)
}

/// `ash_renderer/gi_stats`：读池水位、计数、显存、门控态与 `gi_ms`。
#[system]
pub(crate) fn gi_stats(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    read_gi_stats(world).map_err(port_err)
}

/// `ash_renderer/gi_dump`：把带 patch 调试视图的 LDR 帧拷回写 PPM。
#[system]
pub(crate) fn gi_dump(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: GiDumpParams = parse_params(params, "params 缺失：需要 path（写 .ppm）")?;
    let settings = world
        .get_resource::<GiSettings>()
        .map_or_else(GiSettings::default, |s| *s);
    if !settings.enabled || settings.view == 0 {
        return Err(invalid_params(
            "patch 调试视图当前关闭（gi_set {\"enabled\":true,\"view\":N} 后再 dump）——没有视图可读",
        ));
    }
    let slot = crate::census::frame_dump::check_slot(p.slot.unwrap_or(0) as usize)?;
    crate::census::frame_dump::dump_ldr_frame(world, &p.path, slot)
}

/// `ash_renderer/scgi_stats`：读回全分辨率辐照度，报覆盖率与 L0 量级。
#[system]
pub(crate) fn scgi_stats(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: ScgiStatsParams = parse_params_or_default(params)?;
    read_scgi_stats(p, world).map_err(port_err)
}

/// `ash_renderer/scgi_low_probe`：探查 1/4 屏辐照度 / 覆盖率 / 法线源与帧槽奇偶。
#[system]
pub(crate) fn scgi_low_probe(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: ScgiLowProbeParams = parse_params_or_default(params)?;
    read_scgi_low_probe(p, world).map_err(port_err)
}

/// `ash_renderer/gi_census`：做 cell ↔ patch 双向一致与位置/桶归属对账。
#[system]
pub(crate) fn gi_census(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: GiCensusParams = parse_params_or_default(params)?;
    read_gi_census(p, world).map_err(port_err)
}

/// `ash_renderer/gi_estimate_probe`：单 patch 辐照度与多跳状态对账。
#[system]
pub(crate) fn gi_estimate_probe(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: GiEstimateProbeParams = parse_params_or_default(params)?;
    read_gi_estimate_probe(p, world, |w, slot| {
        let gbuffer = w
            .get_resource::<GBufferGpu>()
            .ok_or_else(|| PortError::internal("资源缺席：GBufferGpu"))?
            .targets();
        let extent = w
            .get_resource::<PostGpu>()
            .ok_or_else(|| PortError::internal("资源缺席：PostGpu"))?
            .smaa()
            .ldr_extent();
        Ok(ProbeGBufferTargets {
            extent,
            normal: gbuffer.normal_image(slot),
            albedo: gbuffer.albedo_image(slot),
            matparam: gbuffer.matparam_image(slot),
            hdr: gbuffer.hdr_image(slot),
        })
    })
    .map_err(port_err)
}
