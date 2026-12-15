//! 光源分簇与透明层协议壳：`light_spawn` / `light_update` / `light_remove` / `light_stats` /
//! `cluster_census` / `transparent_sort_check`。
//!
//! 灯表操作、cluster 计数回读与透明排序回读全部收归 `render/passes/{lighting,transparent}`；
//! 本模块仅在 `transparent_sort_check` 中用 `InstanceLedger` 计算 CPU 深度参照。

use ash_macros::system;
use bevy::{prelude::*, remote::BrpResult};
use serde_json::{json, Value};

use crate::remote::common::{
    cpu_reference::brp_view_proj,
    params::{parse_params, port_err, res},
};
use crate::render::{
    conservative_world_aabb,
    instance_abi::material_is_transparent,
    lighting_port::{
        read_cluster_census, read_light_stats, remove_light_port, spawn_light_port,
        update_light_port, LightParams, LightUpdateParams,
    },
    transparent_port::{read_transparent_row_count, read_transparent_sort_snapshot},
    MeshPool,
};
use crate::scene::InstanceLedger;

#[system]
pub(crate) fn light_spawn(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: LightParams = parse_params(params, "params 缺失：需要 pos 与 color")?;
    let res = spawn_light_port(p, world).map_err(port_err)?;
    Ok(json!({ "slot": res.slot, "count": res.count }))
}

#[system]
pub(crate) fn light_update(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: LightUpdateParams = parse_params(params, "params 缺失：需要 slot")?;
    let res = update_light_port(p, world).map_err(port_err)?;
    Ok(json!({ "slot": res.slot }))
}

#[system]
pub(crate) fn light_remove(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    #[derive(serde::Deserialize)]
    struct P {
        slot: u32,
    }
    let p: P = parse_params(params, "params 缺失：需要 slot")?;
    let res = remove_light_port(p.slot, world).map_err(port_err)?;
    Ok(json!({ "slot": res.slot, "count": res.count }))
}

#[system]
pub(crate) fn light_stats(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let snap = read_light_stats(world).map_err(port_err)?;
    let lights: Vec<Value> = snap
        .lights
        .into_iter()
        .map(|entry| {
            json!({
                "slot": entry.slot,
                "pos": entry.pos,
                "radius": entry.radius,
                "color": entry.color,
                "intensity": entry.intensity,
                "shadow": entry.shadow,
                "type": entry.light_type,
            })
        })
        .collect();
    Ok(json!({
        "count": snap.count,
        "active": snap.active,
        "capacity": snap.capacity,
        "dirty": snap.dirty,
        "dirty_writes_total": snap.dirty_writes_total,
        "lights": lights,
    }))
}

#[system]
pub(crate) fn cluster_census(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let view_proj = brp_view_proj(world, "CPU 参照无法提取视锥")?;
    let transparent_rows = read_transparent_row_count(world).map_err(port_err)?;
    let snap = read_cluster_census(view_proj, transparent_rows, world).map_err(port_err)?;
    let mismatch_sample: Vec<Value> = snap
        .mismatch_sample
        .into_iter()
        .map(|m| json!({ "cluster": m.cluster, "gpu": m.gpu, "cpu": m.cpu }))
        .collect();
    Ok(json!({
        "grid": snap.grid,
        "light_count": snap.light_count,
        "transparent_rows_gpu": snap.transparent_rows_gpu,
        "total_assignments_gpu": snap.total_assignments_gpu,
        "total_assignments_cpu": snap.total_assignments_cpu,
        "mismatch_clusters": snap.mismatch_clusters,
        "mismatch_sample": mismatch_sample,
        "match": snap.matched,
    }))
}

#[system]
pub(crate) fn transparent_sort_check(
    In(_params): In<Option<Value>>,
    world: &mut World,
) -> BrpResult {
    let view_proj = brp_view_proj(world, "CPU 参照无法提取视锥")?;
    let mut cpu_rows: Vec<(u32, f32)> = Vec::new();
    {
        let pool = res::<MeshPool>(world)?;
        let std_materials = res::<Assets<StandardMaterial>>(world)?;
        for (_, row) in res::<InstanceLedger>(world)?.rows() {
            let Some(slot) = row.instance_slot else {
                continue;
            };
            let Some(mesh_slot) = pool.resident(row.mesh.id()) else {
                continue;
            };
            let Some(material) = std_materials.get(&row.material) else {
                continue;
            };
            if !material_is_transparent(material) {
                continue;
            }
            let (wmin, wmax) =
                conservative_world_aabb(&row.model, mesh_slot.local_aabb.0, mesh_slot.local_aabb.1);
            let center: [f32; 3] = std::array::from_fn(|k| (wmin[k] + wmax[k]) * 0.5);
            let clip = view_proj * Vec4::new(center[0], center[1], center[2], 1.0);
            cpu_rows.push((slot, clip.w));
        }
    }
    cpu_rows.sort_by(|a, b| a.1.total_cmp(&b.1));

    let snap = read_transparent_sort_snapshot(world).map_err(port_err)?;
    let n = cpu_rows.len();
    let tail_start = snap.capacity.saturating_sub(n);
    let tail_keys = snap.gpu_keys.get(tail_start..).unwrap_or_default();
    let mut issues = Vec::new();
    if n > 0 {
        for (k, pair) in tail_keys.windows(2).enumerate() {
            let &[prev, cur] = pair else { continue };
            if cur < prev - 1e-4 {
                issues.push(format!("键序错位 @{}: {cur} < {prev}", tail_start + k + 1));
                break;
            }
        }
        let mut gpu_set: Vec<u32> = snap
            .gpu_indices
            .get(tail_start..)
            .unwrap_or_default()
            .to_vec();
        gpu_set.sort_unstable();
        let mut cpu_set: Vec<u32> = cpu_rows.iter().map(|(s, _)| *s).collect();
        cpu_set.sort_unstable();
        if gpu_set != cpu_set {
            issues.push(format!("行集合不一致: gpu={gpu_set:?} cpu={cpu_set:?}"));
        }
        for (k, (gpu_key, (_, key))) in tail_keys.iter().zip(cpu_rows.iter()).enumerate() {
            if (gpu_key - key).abs() > 1e-4 {
                issues.push(format!(
                    "键值偏差 @行{}: gpu={gpu_key} cpu={key}",
                    tail_start + k
                ));
                break;
            }
        }
    }
    Ok(json!({
        "transparent_rows_cpu": n,
        "sorted": issues.is_empty(),
        "issues": issues.into_iter().take(8).collect::<Vec<_>>(),
    }))
}
