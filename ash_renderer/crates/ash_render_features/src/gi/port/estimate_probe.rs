//! GI 控制面：`gi_estimate_probe`（单像素 / 单世界点 / 单 patch 几何、统计与四路辐照度对账）。

use ash::vk;
use bevy::prelude::*;
use serde_json::{json, Value};

use ash_render_core::core::device::buffer::BufferHandle;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::device::one_shot_readback::readback_image_region;
use ash_render_core::core::port_error::{
    port_f16_at as f16_at, port_f32_at as f32_at, port_internal as internal_err,
    port_read_buffer as read_buffer, port_res as res, port_res_mut as res_mut, port_words as words,
    PortError,
};
use ash_render_core::feature_pass::RenderFeatureHost;
use ash_render_core::core::contracts::scene_bridge::ProbeGBufferTargets;
use ash_render_core::core::frame_pool::FramePool;
use crate::gi::config::volume::{
    cell_index, direction_bucket, flat_normal, resolve_cascade, volume_position, volume_to_storage,
    voxel_size, voxel_warp_position, world_from_depth, GI_INV_PRE_EXPOSURE, INVALID_PATCH,
};
use crate::gi::config::GiSettings;
use crate::gi::gi_feature::GiFeature;
use crate::gi::resources::{
    unpack_surface_cache_uniforms, PatchGeometryRecord, PatchIrradianceRecord,
    PatchStatisticsRecord, GI_UBO_SIZE, PATCH_GEOMETRY_SIZE, PATCH_IRRADIANCE_SIZE,
    PATCH_STATISTICS_SIZE, RING_CONFIGS, RING_CONFIG_SIZE, RING_FLIP,
};

use super::census::{read_device_bytes, read_device_u32};

fn invalid_params(msg: impl Into<String>) -> PortError {
    PortError::invalid_params(msg)
}

struct PixelInput {
    surface: Option<(Vec3, Vec3)>,
    shading_normal: Option<Vec3>,
    value: Value,
}

fn pixel_input(
    world: &mut World,
    slot: usize,
    frozen: bool,
    pixel: [u32; 2],
    normal_source: u32,
    targets: ProbeGBufferTargets,
) -> Result<PixelInput, PortError> {
    use ash_render_core::resident::tables::frame_uniform_table::{
        unpack_frame_uniforms, FrameUniformTable, FRAME_UBO_SIZE,
    };

    let frame_bytes = {
        let mut table = res_mut::<FrameUniformTable>(world)?;
        read_buffer(
            table.ubo(slot),
            FRAME_UBO_SIZE as usize,
            "像素对账帧 UBO 读失败",
        )?
    };
    let frame = unpack_frame_uniforms(&frame_bytes).map_err(internal_err("帧 UBO 解包失败"))?;
    let ctx = res::<Context>(world)?;
    let scgi = res::<RenderFeatureHost>(world)?
        .feature::<GiFeature>()
        .ok_or_else(|| PortError::internal("RenderFeatureHost 中缺少 GiFeature"))?
        .gpu()
        .scgi();
    let extent = targets.extent;
    if pixel[0] >= extent.width || pixel[1] >= extent.height {
        return Err(invalid_params("pixel 越出全分辨率目标"));
    }
    let screen_current = frame.scgi[0] != 0;
    if screen_current && (!scgi.initialized() || scgi.full_extent() != extent) {
        return Ok(PixelInput {
            surface: None,
            shading_normal: None,
            value: json!({ "pixel": pixel, "reason": "screen_not_ready" }),
        });
    }
    let origin = [pixel[0].saturating_sub(2), pixel[1].saturating_sub(2)];
    let last = [
        pixel[0].saturating_add(2).min(extent.width - 1),
        pixel[1].saturating_add(2).min(extent.height - 1),
    ];
    let region = vk::Extent2D {
        width: last[0] - origin[0] + 1,
        height: last[1] - origin[1] + 1,
    };
    let depth = readback_image_region(
        ctx,
        res::<FramePool>(world)?.depth_image(slot),
        vk::ImageAspectFlags::DEPTH,
        vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL,
        vk::Offset2D {
            x: origin[0] as i32,
            y: origin[1] as i32,
        },
        region,
        4,
    )
    .map_err(internal_err("深度 stencil 回读失败"))?;
    let read_color = |image, layout, bytes| {
        readback_image_region(
            ctx,
            image,
            vk::ImageAspectFlags::COLOR,
            layout,
            vk::Offset2D {
                x: pixel[0] as i32,
                y: pixel[1] as i32,
            },
            vk::Extent2D {
                width: 1,
                height: 1,
            },
            bytes,
        )
        .map_err(internal_err("像素颜色目标回读失败"))
    };
    let sampled = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
    let normal_bytes = read_color(targets.normal, sampled, 8)?;
    let albedo = read_color(targets.albedo, sampled, 4)?;
    let material = read_color(targets.matparam, sampled, 4)?;
    let hdr = read_color(targets.hdr, sampled, 8)?;
    let irradiance = if screen_current {
        let irr_img = if frozen {
            scgi.irradiance_image()
        } else {
            scgi.irradiance_image_for(slot)
        };
        Some(read_color(irr_img, vk::ImageLayout::GENERAL, 8)?)
    } else {
        None
    };
    let rgba_half = |raw: &[u8]| -> Result<[f32; 4], PortError> {
        Ok([
            f16_at(raw, 0)?,
            f16_at(raw, 2)?,
            f16_at(raw, 4)?,
            f16_at(raw, 6)?,
        ])
    };
    let size = Vec2::new(extent.width as f32, extent.height as f32);
    let uv = (Vec2::new(pixel[0] as f32, pixel[1] as f32) + Vec2::splat(0.5)) / size;
    let view_proj = frame.view_proj.to_cols_array();
    let inv = frame.inv_view_proj;
    let camera = Vec3::new(
        frame.camera_pos[0],
        frame.camera_pos[1],
        frame.camera_pos[2],
    );
    let light = Vec3::new(
        frame.dir_to_light[0],
        frame.dir_to_light[1],
        frame.dir_to_light[2],
    );
    let read_depth_checked = |dx: i32, dy: i32| -> Result<f32, PortError> {
        let nx = pixel[0] as i32 + dx;
        let ny = pixel[1] as i32 + dy;
        if nx < 0 || ny < 0 || nx >= extent.width as i32 || ny >= extent.height as i32 {
            return Ok(0.0);
        }
        let index = (ny as u32 - origin[1]) * region.width + (nx as u32 - origin[0]);
        f32_at(&depth, index as usize * 4)
    };
    let depths9 = [
        read_depth_checked(0, 0)?,
        read_depth_checked(-1, 0)?,
        read_depth_checked(-2, 0)?,
        read_depth_checked(1, 0)?,
        read_depth_checked(2, 0)?,
        read_depth_checked(0, -1)?,
        read_depth_checked(0, -2)?,
        read_depth_checked(0, 1)?,
        read_depth_checked(0, 2)?,
    ];
    let neighbors = [
        (pixel, depths9[0]),
        ([pixel[0].saturating_sub(1), pixel[1]], depths9[1]),
        (
            [pixel[0].saturating_add(1).min(extent.width - 1), pixel[1]],
            depths9[3],
        ),
        (
            [pixel[0], pixel[1].saturating_add(1).min(extent.height - 1)],
            depths9[7],
        ),
        ([pixel[0], pixel[1].saturating_sub(1)], depths9[5]),
    ];
    let mut stencil = Vec::with_capacity(5);
    for (xy, d) in neighbors {
        let neighbor_uv = (Vec2::new(xy[0] as f32, xy[1] as f32) + Vec2::splat(0.5)) / size;
        let position = (d > 0.0).then(|| world_from_depth(neighbor_uv, d, inv).to_array());
        stencil.push(json!({ "pixel": xy, "depth": d, "position": position }));
    }
    let mut value = json!({
        "pixel": pixel, "ubo_slot": slot, "extent": [extent.width, extent.height],
        "view_proj": view_proj, "camera": camera.to_array(), "sun_dir": light.to_array(),
        "depth_stencil": stencil, "normal_source": normal_source,
        "albedo": [
            f32::from(albedo[0]) / 255.0,
            f32::from(albedo[1]) / 255.0,
            f32::from(albedo[2]) / 255.0,
        ],
        "material": {
            "metallic": f32::from(material[0]) / 255.0,
            "ao": f32::from(material[1]) / 255.0,
            "roughness": f32::from(material[2]) / 255.0,
            "reflectance": f32::from(material[3]) / 255.0,
        },
        "hdr": rgba_half(&hdr)?, "hdr_color_space": "linear_srgb_hdr_target",
        "screen_current": screen_current,
        "screen_irradiance": irradiance
            .as_ref()
            .map(|bytes| {
                let mut v = rgba_half(bytes)?;
                for c in &mut v[..3] {
                    *c *= GI_INV_PRE_EXPOSURE;
                }
                Ok::<[f32; 4], PortError>(v)
            })
            .transpose()?,
        "frame_mode": frame.mode,
    });
    if depths9[0] <= 0.0 {
        return Ok(PixelInput {
            surface: None,
            shading_normal: None,
            value,
        });
    }
    let position = world_from_depth(uv, depths9[0], inv);
    let encoded_normal = rgba_half(&normal_bytes)?;
    let mut shading =
        Vec3::new(encoded_normal[0], encoded_normal[1], encoded_normal[2]).normalize_or_zero();
    if shading.dot(camera - position) < 0.0 {
        shading = -shading;
    }
    let flat = flat_normal(uv, Vec2::ONE / size, depths9, inv, camera);
    // 与 flat_normal_resolve.wgsl / patch_alloc.wgsl 一致：9-tap 平法线退化时回退着色法线。
    let selected = if normal_source == 0 && flat.length_squared() >= 1e-8 {
        flat
    } else {
        shading
    };
    value["position"] = json!(position.to_array());
    value["flat_normal"] = json!(flat.to_array());
    value["shading_normal"] = json!(shading.to_array());
    value["selected_normal"] = json!(selected.to_array());
    value["no_l"] = json!(selected.dot(light).max(0.0));
    let valid = position.is_finite() && selected.is_finite() && selected.length_squared() >= 1e-8;
    Ok(PixelInput {
        surface: valid.then_some((position, selected)),
        shading_normal: valid.then_some(shading),
        value,
    })
}

/// `gi_estimate_probe` 参数：`pixel`（全分辨率）或 `position`+`normal`，或 `patch`/`ring`。
#[derive(serde::Deserialize, Default)]
pub struct GiEstimateProbeParams {
    #[serde(default)]
    pixel: Option<[u32; 2]>,
    #[serde(default)]
    patch: Option<u32>,
    #[serde(default)]
    ring: Option<u32>,
    #[serde(default)]
    position: Option<[f32; 3]>,
    #[serde(default)]
    normal: Option<[f32; 3]>,
}

/// `ash_renderer/gi_estimate_probe`：单条 patch 的几何/统计/四份辐照度对账。
///
/// # Errors
/// GI 关 / 资源缺席 / 参数越界 / 读回失败。
pub fn read_gi_estimate_probe(
    mut p: GiEstimateProbeParams,
    world: &mut World,
    probe_targets: impl FnOnce(&World, usize) -> Result<ProbeGBufferTargets, PortError>,
) -> Result<Value, PortError> {
    if p.pixel.is_some()
        && (p.patch.is_some() || p.ring.is_some() || p.position.is_some() || p.normal.is_some())
    {
        return Err(invalid_params("pixel 与 patch/ring/position/normal 互斥"));
    }
    let settings = world
        .get_resource::<GiSettings>()
        .map_or_else(GiSettings::default, |s| *s);
    if !settings.enabled {
        return Ok(json!({ "enabled": false }));
    }
    {
        let ctx = res::<Context>(world)?;
        unsafe { ctx.device.device_wait_idle() }.map_err(internal_err("估计对账前排空失败"))?;
    }
    let Some((submitted, frozen)) = res::<RenderFeatureHost>(world)?
        .feature::<GiFeature>()
        .ok_or_else(|| PortError::internal("RenderFeatureHost 中缺少 GiFeature"))?
        .gpu()
        .tables()
        .active_gi_frame()
    else {
        return Ok(json!({ "enabled": true, "alive": false, "reason": "not_ready" }));
    };
    let slot = submitted.slot;
    let submission = json!({
        "slot": slot,
        "frozen": frozen,
        "gi_frame_index": submitted.frame_index,
        "normal_source": submitted.normal_source,
        "estimation": submitted.has_estimation,
        "scgi": submitted.has_scgi,
        "extent": submitted.extent,
        "requested_normal_source": settings.normal_source,
    });
    let mut input = json!(null);
    let mut pixel_shading_normal: Option<Vec3> = None;
    if let Some(pixel) = p.pixel {
        if !settings.estimation || !submitted.has_estimation {
            return Ok(json!({
                "enabled": true, "alive": false, "reason": "producer_stopped",
                "submission": submission
            }));
        }
        let targets = probe_targets(world, slot)?;
        let extent = targets.extent;
        if submitted.extent != [extent.width, extent.height] {
            return Ok(json!({
                "enabled": true, "alive": false, "reason": "frame_extent_changed",
                "submission": submission
            }));
        }
        let PixelInput {
            surface,
            shading_normal,
            value,
        } = pixel_input(world, slot, frozen, pixel, submitted.normal_source, targets)?;
        input = value;
        input["submission"] = submission.clone();
        let Some((position, normal)) = surface else {
            return Ok(json!({
                "enabled": true, "alive": false, "reason": "invalid_surface", "input": input
            }));
        };
        pixel_shading_normal = shading_normal;
        p.position = Some(position.to_array());
        p.normal = Some(normal.to_array());
    }

    let (
        config,
        ubo_data,
        ring_h,
        cell_patch_h,
        patch_cell_h,
        patch_geo_h,
        patch_stat_h,
        irr0_h,
        irr1_h,
        flt0_h,
        flt1_h,
    ) = {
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
            ubo_data,
            tables.ring_handle(),
            tables.cell_patch_handle(),
            tables.patch_cell_handle(),
            tables.patch_geometry_handle(),
            tables.patch_statistics_handle(),
            tables.patch_irradiance0_handle(),
            tables.patch_irradiance1_handle(),
            tables.filtered_irradiance0_handle(),
            tables.filtered_irradiance1_handle(),
        )
    };
    let frame_cursor = res::<FramePool>(world)?.current_index();
    let ctx = res::<Context>(world)?;
    let mut lookup = json!(null);
    let patch = if let Some(position) = p.position {
        let normal = Vec3::from_array(
            p.normal
                .ok_or_else(|| invalid_params("position 查表需要 normal"))?,
        );
        let position = Vec3::from_array(position);
        if !position.is_finite() || !normal.is_finite() || normal.length_squared() < 1e-8 {
            return Err(invalid_params("position/normal 必须有限，normal 不得为零"));
        }
        let center = ubo_data.target_pos;
        lookup = json!({
            "ubo_slot": slot, "next_frame_slot": frame_cursor,
            "frame_slots": ash_render_core::core::device::context::MAX_FRAMES_IN_FLIGHT,
            "gi_frame_index": ubo_data.frame_index,
            "center": center.to_array(), "voxel_min": config.voxel_min,
            "res": config.res, "cascades": config.cascades,
        });
        let Some(c0) = resolve_cascade(
            center,
            position,
            config.voxel_min,
            config.res,
            config.cascades,
        ) else {
            return Ok(json!({
                "enabled": true, "alive": false, "reason": "outside_volume",
                "lookup": lookup, "input": input
            }));
        };
        let n_unit = normal.normalize();
        let bucket = direction_bucket(n_unit.to_array());
        let mut found = None;
        let mut unestimated_fallback = None;
        let mut first_cell = 0u32;
        for cascade in c0..config.cascades {
            let offset = ubo_data.cascade_offsets[cascade as usize];
            let voxel = voxel_size(config.voxel_min, cascade);
            let warped = voxel_warp_position(position, voxel);
            let pv = volume_position(warped, voxel, offset, config.res as i32);
            let storage = volume_to_storage(pv, offset, config.res as i32);
            let cell = cell_index(cascade, storage, bucket, config.res);
            if cascade == c0 {
                first_cell = cell;
            }
            let candidate = read_device_u32(ctx, cell_patch_h, cell, "cell→patch 读失败")?;
            if candidate != INVALID_PATCH {
                // 对齐 screen_gather：优先选择 update_count >= 1 的已估计 patch，仅全部未估计时回退首槽。
                let mut st_raw = [0u8; PATCH_STATISTICS_SIZE as usize];
                read_device_bytes(
                    ctx,
                    patch_stat_h,
                    u64::from(candidate) * PATCH_STATISTICS_SIZE,
                    &mut st_raw,
                    "候选 patch 统计读失败",
                )?;
                let st = PatchStatisticsRecord::decode(&st_raw);
                if st.update_count >= 1 {
                    found = Some(candidate);
                    break;
                }
                if unestimated_fallback.is_none() {
                    unestimated_fallback = Some(candidate);
                }
            }
        }
        let Some(patch) = found.or(unestimated_fallback) else {
            return Ok(json!({
                "enabled": true, "alive": false, "cell": first_cell, "reason": "cache_miss",
                "lookup": lookup, "input": input
            }));
        };
        patch
    } else if p.normal.is_some() {
        return Err(invalid_params("normal 查表需要 position"));
    } else if let Some(ring_index) = p.ring {
        let mut ring_raw = [0u8; RING_CONFIG_SIZE as usize];
        read_device_bytes(ctx, ring_h, 0, &mut ring_raw, "GI ring 配置读失败")?;
        let ring = words(&ring_raw);
        let flip = ring[RING_FLIP] as usize;
        let count = ring[RING_CONFIGS + flip * 4 + 1];
        if ring_index >= count {
            return Err(invalid_params(format!(
                "ring 下标越界（本帧 ring 里 {count} 条）"
            )));
        }
        let start = ring[RING_CONFIGS + flip * 4];
        (start + ring_index) % config.capacity.max(1)
    } else {
        p.patch.unwrap_or(0)
    };
    if patch >= config.capacity {
        return Err(invalid_params(format!(
            "patch 越界（池容量 {}）",
            config.capacity
        )));
    }

    let cell = read_device_u32(ctx, patch_cell_h, patch, "patch→cell 读失败")?;
    let mut geo_raw = [0u8; PATCH_GEOMETRY_SIZE as usize];
    read_device_bytes(
        ctx,
        patch_geo_h,
        u64::from(patch) * PATCH_GEOMETRY_SIZE,
        &mut geo_raw,
        "patch 几何读失败",
    )?;
    let mut stat_raw = [0u8; PATCH_STATISTICS_SIZE as usize];
    read_device_bytes(
        ctx,
        patch_stat_h,
        u64::from(patch) * PATCH_STATISTICS_SIZE,
        &mut stat_raw,
        "patch 统计读失败",
    )?;
    let read_irr =
        |h: BufferHandle, label: &'static str| -> Result<PatchIrradianceRecord, PortError> {
            let mut raw = [0u8; PATCH_IRRADIANCE_SIZE as usize];
            read_device_bytes(
                ctx,
                h,
                u64::from(patch) * PATCH_IRRADIANCE_SIZE,
                &mut raw,
                label,
            )?;
            Ok(PatchIrradianceRecord::decode(&raw))
        };
    let irr0 = read_irr(irr0_h, "patch 辐照度 0 读失败")?;
    let irr1 = read_irr(irr1_h, "patch 辐照度 1 读失败")?;
    let spatial = read_irr(flt0_h, "patch 空间滤波读失败")?;
    let temporal = read_irr(flt1_h, "patch 时域滤波读失败")?;

    let frame_index = ubo_data.frame_index;
    if frame_index != submitted.frame_index {
        return Err(internal_err("GI UBO 与提交快照帧号不一致")(
            format!("UBO={frame_index}, submitted={}", submitted.frame_index),
        ));
    }
    let geo = PatchGeometryRecord::decode(&geo_raw);
    let stat = PatchStatisticsRecord::decode(&stat_raw);
    let world_filter_ran = submitted.has_scgi || (settings.view == 13 && submitted.has_estimation);
    let temporal_stamp_lo = (frame_index & 0xFFFF) as f32 + 1.0;
    let temporal_stamp_hi = (frame_index >> 16) as f32 + 1.0;
    let temporal_stamp_ok =
        temporal.w[0] == temporal_stamp_lo && temporal.w[1] == temporal_stamp_hi;
    let active_irradiance_source = if world_filter_ran && settings.temporal_filter && temporal_stamp_ok {
        "irradiance_temporal"
    } else if world_filter_ran && settings.spatial_filter {
        "irradiance_spatial"
    } else if (frame_index & 1) == 1 {
        "irradiance_b"
    } else {
        "irradiance_a"
    };
    let shading_arr = pixel_shading_normal.map(|n| n.to_array());
    let irradiance_json = |rec: PatchIrradianceRecord| -> Value {
        json!({
            "l0": rec.l0,
            "l1x": rec.l1x,
            "l1y": rec.l1y,
            "l1z": rec.l1z,
            "evaluated": rec.evaluate(geo.normal),
            "evaluated_normal": geo.normal,
            "evaluated_shading": shading_arr.map(|n| rec.evaluate(n)),
            "evaluated_shading_normal": shading_arr,
            "reserved": rec.w,
        })
    };
    Ok(json!({
        "enabled": true,
        "frozen": frozen,
        "patch": patch,
        "alive": cell != INVALID_PATCH,
        "cell": if cell == INVALID_PATCH { json!(null) } else { json!(cell) },
        "geometry": { "position": geo.position, "normal": geo.normal },
        "statistics": {
            "mean": stat.mean,
            "sun_exposure": stat.sun_exposure,
            "variance": stat.variance,
            "state": stat.state,
            "rank": stat.rank(),
            "request": stat.request,
            "update_count": stat.update_count,
            "heartbeat": stat.heartbeat,
        },
        "ubo_slot": slot,
        "gi_frame_index": frame_index,
        "lookup": lookup,
        "input": input,
        "submission": submission,
        "raw_current": submitted.has_estimation,
        "parity_hint": frame_index & 1,
        "active_irradiance_source": active_irradiance_source,
        "irradiance_a": irradiance_json(irr0),
        "irradiance_b": irradiance_json(irr1),
        "irradiance_spatial": irradiance_json(spatial),
        "irradiance_temporal": irradiance_json(temporal),
    }))
}
