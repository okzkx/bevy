//! 级联阴影协议壳：`shadow_set` / `shadow_compact_set` / `shadow_stats`。
//!
//! GPU 侧 UBO 字节偏移、标记环与压缩计数回读收归 `render/passes/shadow/shadow_port.rs`，
//! 本模块仅按 `InstanceLedger` 收集实体世界 AABB 并拼装 JSON。

use ash_macros::system;
use bevy::{prelude::*, remote::BrpResult};
use serde_json::{json, Value};

use crate::remote::common::params::{parse_enabled, port_err, res};
use crate::render::{
    apply_shadow_compact, apply_shadow_enabled, conservative_world_aabb, read_shadow_stats,
    MeshPool,
};
use crate::scene::InstanceLedger;

#[system]
pub(crate) fn shadow_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let enabled = parse_enabled(params)?;
    let previous = apply_shadow_enabled(world, enabled).map_err(port_err)?;
    Ok(json!({ "enabled": enabled, "previous": previous }))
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
    Ok(json!({
        "enabled": snapshot.enabled,
        "bound": snapshot.bound,
        "slots": slot_reports,
        "note": "读数 = 各帧槽最近一次 compute 输出（陈旧 ≤2 帧）；槽 s 的标记与槽 s 的 UBO 同帧同源",
    }))
}
