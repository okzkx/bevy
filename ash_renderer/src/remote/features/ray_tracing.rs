//! 光线求交协议壳：`ray_tracing_set` / `ray_tracing_stats` / `ray_tracing_dump` / `ray_tracing_census`。
//! 只做 JSON 参数解码与结构化快照序列化，业务逻辑与回读全部由 `render::passes::ray_tracing::port` 承担。

use ash_macros::system;
use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use crate::remote::common::params::{parse_params, parse_params_or_default, port_err};
use crate::render::ray_tracing_port::{
    apply_ray_tracing_settings, read_ray_tracing_census, read_ray_tracing_dump,
    read_ray_tracing_stats, RayTracingCensusParams, RayTracingCensusSnapshot, RayTracingDumpParams,
    RayTracingSetParams,
};

#[system]
pub(crate) fn ray_tracing_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: RayTracingSetParams =
        parse_params(params, "params 缺失：需要 enabled（可选 view 0|1|2）")?;
    let r = apply_ray_tracing_settings(p, world).map_err(port_err)?;
    Ok(json!({
        "enabled": r.enabled,
        "previous": r.previous,
        "view": r.view,
        "debug": r.debug,
        "previous_debug": r.previous_debug,
        "supported": r.supported,
    }))
}

#[system]
pub(crate) fn ray_tracing_stats(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let s = read_ray_tracing_stats(world).map_err(port_err)?;
    Ok(json!({
        "enabled": s.enabled,
        "supported": s.supported,
        "view": s.view,
        "support": {
            "enabled": s.support.enabled,
            "bufferDeviceAddress": s.support.buffer_device_address,
            "accelerationStructure": s.support.acceleration_structure,
            "rayQuery": s.support.ray_query,
            "accelerationStructureExt": s.support.acceleration_structure_ext,
            "rayQueryExt": s.support.ray_query_ext,
            "deferredHostOperations": s.support.deferred_host_operations,
            "missing": s.support.missing,
        },
        "blas": {
            "count": s.blas.count,
            "pending": s.blas.pending,
            "bytes": s.blas.bytes,
        },
        "tlas": {
            "instances": s.tlas.instances,
            "capacity": s.tlas.capacity,
            "bytes": s.tlas.bytes,
        },
        "debug": {
            "enabled": s.debug.enabled,
            "rays": s.debug.rays,
            "hits": s.debug.hits,
            "hit_rate": s.debug.hit_rate,
            "last_tlas_ms": s.debug.last_tlas_ms,
            "last_rays_ms": s.debug.last_rays_ms,
        },
    }))
}

#[system]
pub(crate) fn ray_tracing_dump(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: RayTracingDumpParams = parse_params(params, "params 缺失：需要 path（写 .ppm）")?;
    let r = read_ray_tracing_dump(p, world).map_err(port_err)?;
    Ok(json!({
        "path": r.path,
        "width": r.width,
        "height": r.height,
        "view": r.view,
        "slot": r.slot,
        "bytes": r.bytes,
    }))
}

#[system]
pub(crate) fn ray_tracing_census(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: RayTracingCensusParams = parse_params_or_default(params)?;
    match read_ray_tracing_census(p, world).map_err(port_err)? {
        RayTracingCensusSnapshot::Unavailable { supported } => Ok(json!({
            "supported": supported,
            "enabled": false,
        })),
        RayTracingCensusSnapshot::Active {
            slot,
            used_object_slots,
            address_tables,
            instances,
        } => {
            let address_tables_json: Vec<Value> = address_tables
                .into_iter()
                .map(|table| {
                    let rows: Vec<Value> = table
                        .nonzero
                        .into_iter()
                        .map(|row| json!({ "slot": row.slot, "address": row.address }))
                        .collect();
                    json!({ "frame_slot": table.frame_slot, "nonzero": rows })
                })
                .collect();
            let instances_json: Vec<Value> = instances
                .into_iter()
                .map(|inst| {
                    json!({
                        "i": inst.index,
                        "transform": inst.transform,
                        "custom_index": inst.custom_index,
                        "mask": inst.mask,
                        "sbt_offset": inst.sbt_offset,
                        "flags": inst.flags,
                        "address": inst.address,
                    })
                })
                .collect();
            Ok(json!({
                "supported": true,
                "enabled": true,
                "slot": slot,
                "used_object_slots": used_object_slots,
                "address_tables": address_tables_json,
                "instances": instances_json,
            }))
        }
    }
}
