//! 级联阴影协议壳：`shadow_set` / `shadow_compact_set` / `shadow_stats`（100% 向后兼容）。
//!
//! 参数校验与 UBO/标记回读收归 `render/passes/shadow/port/`，本模块只做 JSON 协议适配。

use ash_macros::system;
use bevy::{prelude::*, remote::BrpResult};
use serde_json::{json, Value};

use crate::remote::common::params::{invalid_params, parse_enabled, parse_params, port_err, res};
use crate::render::{
    conservative_world_aabb,
    shadow_port::{
        apply_shadow_compact, apply_shadow_settings, read_shadow_stats, ShadowSetParams,
    },
    MeshPool, ShadowBackend, ShadowDebugMode, ShadowQuality, ShadowSettings,
};
use crate::scene::InstanceLedger;

#[derive(serde::Deserialize)]
struct ShadowSetRequest {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    quality: Option<String>,
    #[serde(default)]
    force_update: Option<bool>,
    #[serde(default)]
    shadow_distance: Option<f32>,
    #[serde(default)]
    sun_angular_radius_deg: Option<f32>,
    #[serde(default)]
    mask_cascades: Option<u32>,
    #[serde(default)]
    min_caster_texels: Option<f32>,
    #[serde(default)]
    backface_culling: Option<bool>,
    #[serde(default)]
    contact_shadows: Option<bool>,
    #[serde(default)]
    contact_length: Option<f32>,
    #[serde(default)]
    contact_thickness: Option<f32>,
    #[serde(default)]
    denoise: Option<bool>,
    #[serde(default)]
    transparent_receive: Option<bool>,
    #[serde(default)]
    debug_mode: Option<String>,
    #[serde(default)]
    debug_slice: Option<u32>,
    #[serde(default)]
    backend: Option<String>,
}

fn settings_json(s: &ShadowSettings) -> Value {
    json!({
        "enabled": s.enabled,
        "quality": s.quality.as_str(),
        "force_update": s.force_update,
        "shadow_distance": s.shadow_distance,
        "sun_angular_radius_deg": s.sun_angular_radius_deg,
        "mask_cascades": s.mask_cascades,
        "min_caster_texels": s.min_caster_texels,
        "backface_culling": s.backface_culling,
        "contact_shadows": s.contact_shadows,
        "contact_length": s.contact_length,
        "contact_thickness": s.contact_thickness,
        "denoise": s.denoise,
        "transparent_receive": s.transparent_receive,
        "debug_mode": s.debug_mode.as_str(),
        "debug_slice": s.debug_slice,
        "backend": s.backend.as_str(),
    })
}

#[system]
pub(crate) fn shadow_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let req: ShadowSetRequest = parse_params(params, "params 缺失：需要至少一个阴影设置字段")?;
    let quality = req
        .quality
        .as_deref()
        .map(|s| {
            ShadowQuality::parse(s)
                .ok_or_else(|| invalid_params(format!("未知 quality: {s}（支持 low/medium/high/ultra）")))
        })
        .transpose()?;
    let debug_mode = req
        .debug_mode
        .as_deref()
        .map(|s| {
            ShadowDebugMode::parse(s).ok_or_else(|| {
                invalid_params(format!(
                    "未知 debug_mode: {s}（支持 off/cascades/mask/map_slice）"
                ))
            })
        })
        .transpose()?;
    let backend = req
        .backend
        .as_deref()
        .map(|s| {
            ShadowBackend::parse(s)
                .ok_or_else(|| invalid_params(format!("未知 backend: {s}（支持 csm/ray_traced）")))
        })
        .transpose()?;

    if req.enabled.is_none()
        && quality.is_none()
        && req.force_update.is_none()
        && req.shadow_distance.is_none()
        && req.sun_angular_radius_deg.is_none()
        && req.mask_cascades.is_none()
        && req.min_caster_texels.is_none()
        && req.backface_culling.is_none()
        && req.contact_shadows.is_none()
        && req.contact_length.is_none()
        && req.contact_thickness.is_none()
        && req.denoise.is_none()
        && req.transparent_receive.is_none()
        && debug_mode.is_none()
        && req.debug_slice.is_none()
        && backend.is_none()
    {
        return Err(invalid_params("至少提供一个阴影设置字段"));
    }

    let res = apply_shadow_settings(
        world,
        ShadowSetParams {
            enabled: req.enabled,
            quality,
            force_update: req.force_update,
            shadow_distance: req.shadow_distance,
            sun_angular_radius_deg: req.sun_angular_radius_deg,
            mask_cascades: req.mask_cascades,
            min_caster_texels: req.min_caster_texels,
            backface_culling: req.backface_culling,
            contact_shadows: req.contact_shadows,
            contact_length: req.contact_length,
            contact_thickness: req.contact_thickness,
            denoise: req.denoise,
            transparent_receive: req.transparent_receive,
            debug_mode,
            debug_slice: req.debug_slice,
            backend,
        },
    )
    .map_err(port_err)?;
    Ok(json!({
        "enabled": res.enabled,
        "previous": res.previous,
        "force_update": res.force_update,
        "previous_force_update": res.previous_force_update,
        "quality": res.settings.quality.as_str(),
        "settings": settings_json(&res.settings),
    }))
}

#[system]
pub(crate) fn shadow_compact_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let enabled = parse_enabled(params)?;
    let previous = apply_shadow_compact(world, enabled).map_err(port_err)?;
    Ok(json!({ "compact": enabled, "previous": previous }))
}

#[system]
pub(crate) fn shadow_stats(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let mut boxes = Vec::new();
    {
        let pool = res::<MeshPool>(world)?;
        for (_entity, row) in res::<InstanceLedger>(world)?.rows() {
            let Some(slot) = row.instance_slot else {
                continue;
            };
            let Some(mesh_slot) = pool.resident(row.mesh.id()) else {
                continue;
            };
            boxes.push((
                slot,
                conservative_world_aabb(&row.model, mesh_slot.local_aabb.0, mesh_slot.local_aabb.1),
            ));
        }
    }
    let snapshot = read_shadow_stats(world, &boxes).map_err(port_err)?;
    let slot_reports: Vec<Value> = snapshot
        .slots
        .into_iter()
        .map(|s| {
            let cascades: Vec<Value> = s
                .cascades
                .into_iter()
                .map(|c| {
                    json!({
                        "gpu_visible": c.gpu_visible,
                        "cpu_visible": c.cpu_visible,
                        "mismatches": c.mismatches,
                        "cascade_view_proj": c.view_proj,
                        "texel_world": c.texel_world,
                        "inv_span": c.inv_span,
                        "planes": c.planes,
                    })
                })
                .collect();
            json!({
                "slot": s.slot,
                "splits": s.splits,
                "compact": s.compact,
                "commands": {
                    "opaque": s.opaque_commands,
                    "mask": s.mask_commands,
                },
                "cascades": cascades,
            })
        })
        .collect();
    let t = snapshot.timings_ms;
    let c = snapshot.cache;
    let skip_rate = if c.total_frames > 0 {
        c.static_skipped_frames as f64 / c.total_frames as f64
    } else {
        0.0
    };
    Ok(json!({
        "enabled": snapshot.enabled,
        "force_update": snapshot.force_update,
        "quality": snapshot.settings.quality.as_str(),
        "map_size": snapshot.map_size,
        "depth_format": snapshot.depth_format,
        "depth_vram_mib": snapshot.depth_vram_bytes as f64 / (1024.0 * 1024.0),
        "backend": snapshot.settings.backend.as_str(),
        "rt_supported": snapshot.rt_supported,
        "rt_active": snapshot.rt_active,
        "settings": settings_json(&snapshot.settings),
        "bound": snapshot.bound,
        "timings_ms": {
            "build": t.build_ms,
            "c0": t.c0_ms,
            "c1": t.c1_ms,
            "c2": t.c2_ms,
            "c3": t.c3_ms,
            "depth_total": t.depth_total_ms,
            "eval": t.eval_ms,
            "total": t.build_ms + t.depth_total_ms + t.eval_ms,
        },
        "cache": {
            "total_frames": c.total_frames,
            "static_skipped_frames": c.static_skipped_frames,
            "static_skip_rate": skip_rate,
            "cascade_updates": c.cascade_updates,
            "cascade_skips": c.cascade_skips,
            "last_dirty_mask": c.last_dirty_mask,
        },
        "slots": slot_reports,
        "note": "读数 = 各帧槽最近一次 compute 输出（陈旧 ≤2 帧）；槽 s 的标记与槽 s 的 UBO 同帧同源",
    }))
}
