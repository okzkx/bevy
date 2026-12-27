//! GI 控制面：`gi_census`（cell↔patch 双向一致性抽检）与设备显存段回读助手。

use bevy::prelude::*;
use serde_json::{json, Value};

use ash_render_core::core::device::buffer::BufferHandle;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::device::one_shot_readback::readback_buffer_range;
use ash_render_core::core::port_error::{
    port_internal as internal_err, port_read_buffer as read_buffer, port_res as res,
    port_res_mut as res_mut, port_words as words, PortError,
};
use crate::gi::config::volume::{
    cell_bucket, cell_cascade, cell_storage, direction_bucket, storage_to_volume,
    volume_world_center, voxel_size, voxel_warp_position, INVALID_PATCH, MAX_CASCADES,
};
use ash_render_core::feature_pass::RenderFeatureHost;
use crate::gi::config::GiSettings;
use crate::gi::gi_feature::GiFeature;
use crate::gi::resources::{
    unpack_surface_cache_uniforms, PatchGeometryRecord, PatchStatisticsRecord, GI_UBO_SIZE,
    PATCH_GEOMETRY_SIZE, PATCH_STATISTICS_SIZE, RING_CONFIGS, RING_CONFIG_SIZE, RING_FLIP,
};

pub(super) fn read_device_bytes(
    ctx: &Context,
    handle: BufferHandle,
    offset: u64,
    out: &mut [u8],
    label: &'static str,
) -> Result<(), PortError> {
    readback_buffer_range(ctx, handle, offset, out).map_err(internal_err(label))
}

pub(super) fn read_device_u32(
    ctx: &Context,
    handle: BufferHandle,
    index: u32,
    label: &'static str,
) -> Result<u32, PortError> {
    let mut raw = [0u8; 4];
    read_device_bytes(ctx, handle, u64::from(index) * 4, &mut raw, label)?;
    Ok(u32::from_le_bytes(raw))
}

/// 从环形设备表读连续 `count` 条记录（最多 2 次回读即可覆盖绕圈边界）。
fn read_ring_records(
    ctx: &Context,
    handle: BufferHandle,
    start: u32,
    count: u32,
    capacity: u32,
    elem_size: u64,
    label: &'static str,
) -> Result<Vec<u8>, PortError> {
    let total = count as usize * elem_size as usize;
    let mut out = vec![0u8; total];
    if count == 0 || capacity == 0 {
        return Ok(out);
    }
    let first = count.min(capacity - start);
    let first_bytes = first as usize * elem_size as usize;
    read_device_bytes(
        ctx,
        handle,
        u64::from(start) * elem_size,
        &mut out[..first_bytes],
        label,
    )?;
    if first < count {
        read_device_bytes(ctx, handle, 0, &mut out[first_bytes..], label)?;
    }
    Ok(out)
}

/// `gi_census` 参数：抽检前 N 条 ring 槽（缺省 8，上限 64）。
#[derive(serde::Deserialize, Default)]
pub struct GiCensusParams {
    #[serde(default)]
    patches: Option<u32>,
}

/// `ash_renderer/gi_census`：cell↔patch 双向一致、patch 位置落在所属体素内、法线落在所属桶内。
///
/// # Errors
/// GI 关 / 资源缺席 / 读回失败。
pub fn read_gi_census(p: GiCensusParams, world: &mut World) -> Result<Value, PortError> {
    let settings = world
        .get_resource::<GiSettings>()
        .map_or_else(GiSettings::default, |s| *s);
    if !settings.enabled {
        return Ok(json!({ "enabled": false }));
    }
    {
        let ctx = res::<Context>(world)?;
        unsafe { ctx.device.device_wait_idle() }.map_err(internal_err("GI 对账前排空失败"))?;
    }
    let Some((submitted, frozen)) = res::<RenderFeatureHost>(world)?
        .feature::<GiFeature>()
        .ok_or_else(|| PortError::internal("RenderFeatureHost 中缺少 GiFeature"))?
        .gpu()
        .tables()
        .active_gi_frame()
    else {
        return Ok(json!({ "enabled": true, "reason": "not_ready" }));
    };
    let slot = submitted.slot;
    let (config, ring_h, patch_cell_h, patch_geo_h, patch_stat_h, cell_patch_h, ubo_data) = {
        let mut host = res_mut::<RenderFeatureHost>(world)?;
        let gi_gpu = host
            .feature_mut::<GiFeature>()
            .ok_or_else(|| PortError::internal("RenderFeatureHost 中缺少 GiFeature"))?
            .gpu_mut();
        let tables = gi_gpu.tables_mut();
        let ubo_bytes = read_buffer(tables.ubo(slot), GI_UBO_SIZE as usize, "GI UBO 读失败")?;
        let ubo_data = unpack_surface_cache_uniforms(&ubo_bytes)
            .ok_or_else(|| internal_err("GI UBO 长度不足")("GI UBO 解码失败"))?;
        (
            tables.config(),
            tables.ring_handle(),
            tables.patch_cell_handle(),
            tables.patch_geometry_handle(),
            tables.patch_statistics_handle(),
            tables.cell_patch_handle(),
            ubo_data,
        )
    };
    let ctx = res::<Context>(world)?;
    let mut ring_raw = [0u8; RING_CONFIG_SIZE as usize];
    read_device_bytes(ctx, ring_h, 0, &mut ring_raw, "GI ring 配置读失败")?;
    let ring = words(&ring_raw);
    let flip = ring[RING_FLIP] as usize;
    let start = ring[RING_CONFIGS + flip * 4];
    let count = ring[RING_CONFIGS + flip * 4 + 1];
    let n = p.patches.unwrap_or(8).min(64);
    let checked = n.min(count);
    let cap = config.capacity.max(1);
    let cells_raw =
        read_ring_records(ctx, patch_cell_h, start, checked, cap, 4, "patch→cell 读失败")?;
    let geos_raw = read_ring_records(
        ctx,
        patch_geo_h,
        start,
        checked,
        cap,
        PATCH_GEOMETRY_SIZE,
        "patch 几何读失败",
    )?;
    let stats_raw = read_ring_records(
        ctx,
        patch_stat_h,
        start,
        checked,
        cap,
        PATCH_STATISTICS_SIZE,
        "patch 统计读失败",
    )?;

    let res_value = config.res;
    let mut rows = Vec::with_capacity(checked as usize);
    let mut consistent = 0u32;
    let mut dead = 0u32;
    let mut dangling = 0u32;
    let mut in_voxel = 0u32;
    let mut bucket_ok = 0u32;
    for i in 0..checked {
        let idx = i as usize;
        let ring_index = (start + i) % cap;
        let cell =
            u32::from_le_bytes(cells_raw[idx * 4..idx * 4 + 4].try_into().unwrap_or([0; 4]));
        if cell == INVALID_PATCH {
            dead += 1;
            continue;
        }
        let mut geo_buf = [0u8; PATCH_GEOMETRY_SIZE as usize];
        geo_buf.copy_from_slice(&geos_raw[idx * 32..idx * 32 + 32]);
        let geo = PatchGeometryRecord::decode(&geo_buf);
        let mut stat_buf = [0u8; PATCH_STATISTICS_SIZE as usize];
        stat_buf.copy_from_slice(&stats_raw[idx * 48..idx * 48 + 48]);
        let stat = PatchStatisticsRecord::decode(&stat_buf);

        let mapped = read_device_u32(ctx, cell_patch_h, cell, "cell→patch 读失败")?;
        let mutual = mapped == ring_index;
        if mutual {
            consistent += 1;
        } else {
            dangling += 1;
        }
        let cascade = cell_cascade(cell, res_value);
        let storage = cell_storage(cell, res_value);
        let bucket = cell_bucket(cell);
        let offset = if (cascade as usize) < MAX_CASCADES {
            ubo_data.cascade_offsets[cascade as usize]
        } else {
            IVec3::ZERO
        };
        let voxel = voxel_size(config.voxel_min, cascade);
        let center = volume_world_center(
            storage_to_volume(storage, offset, res_value as i32),
            offset,
            voxel,
            res_value as i32,
        );
        let pos = Vec3::from_array(geo.position);
        let warped = voxel_warp_position(pos, voxel);
        let diff = warped - center;
        let distance = diff.length();
        // 按 Chebyshev 半体素界核验，精准对应体素立方体范围而非放行半格越界的欧氏球。
        let max_axis_distance = diff.abs().max_element();
        let within = max_axis_distance <= voxel * 0.5 + 1e-4;
        if within {
            in_voxel += 1;
        }
        let normal_bucket = direction_bucket(geo.normal);
        let normal_ok = normal_bucket == bucket;
        if normal_ok {
            bucket_ok += 1;
        }
        rows.push(json!({
            "ring": ring_index,
            "cell": cell,
            "cascade": cascade,
            "storage": [storage.x, storage.y, storage.z],
            "bucket": bucket,
            "mapped": if mapped == INVALID_PATCH { json!(null) } else { json!(mapped) },
            "mutual": mutual,
            "position": geo.position,
            "distance_to_voxel_center": distance,
            "max_axis_distance_to_voxel_center": max_axis_distance,
            "voxel": voxel,
            "in_voxel": within,
            "normal_bucket": normal_bucket,
            "bucket_ok": normal_ok,
            "heartbeat": stat.heartbeat,
            "state": stat.state,
        }));
    }
    Ok(json!({
        "enabled": true,
        "frozen": frozen,
        "slot": slot,
        "checked": checked,
        "ring_count": count,
        "summary": {
            "consistent": consistent,
            "dangling": dangling,
            "dead": dead,
            "in_voxel": in_voxel,
            "bucket_ok": bucket_ok,
        },
        "rows": rows,
    }))
}
