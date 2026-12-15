//! 级联阴影协议壳：`shadow_set` / `shadow_compact_set` / `shadow_stats`。
//!
//! GPU 侧 UBO 字节偏移、标记环与压缩计数回读收归 `render/passes/shadow/shadow_port.rs`，
//! 本模块仅按 `InstanceLedger` 收集实体世界 AABB 并拼装 JSON。

use ash_macros::system;
use bevy::{prelude::*, remote::BrpResult};
use serde_json::{json, Value};

use crate::remote::common::params::{invalid_params, parse_enabled, parse_params, port_err, res};
use crate::render::{
    apply_shadow_compact, apply_shadow_settings, conservative_world_aabb, read_shadow_stats,
    MeshPool, ShadowSetParams,
};
use crate::scene::InstanceLedger;

#[derive(serde::Deserialize)]
struct ShadowSetRequest {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    force_update: Option<bool>,
    #[serde(default)]
    backface_culling: Option<bool>,
    #[serde(default)]
    mask_cascades: Option<u32>,
    #[serde(default)]
    min_caster_texels: Option<f32>,
}

#[system]
pub(crate) fn shadow_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let req: ShadowSetRequest = parse_params(params, "params 缺失：需要至少一个阴影设置字段")?;
    if req.enabled.is_none()
        && req.force_update.is_none()
        && req.backface_culling.is_none()
        && req.mask_cascades.is_none()
        && req.min_caster_texels.is_none()
    {
        return Err(invalid_params("至少提供一个阴影设置字段"));
    }
    let res = apply_shadow_settings(
        world,
        ShadowSetParams {
            enabled: req.enabled,
            force_update: req.force_update,
            backface_culling: req.backface_culling,
            mask_cascades: req.mask_cascades,
            min_caster_texels: req.min_caster_texels,
        },
    )
    .map_err(port_err)?;
    Ok(json!({
        "enabled": res.enabled,
        "previous": res.previous,
        "force_update": res.force_update,
        "previous_force_update": res.previous_force_update,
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
