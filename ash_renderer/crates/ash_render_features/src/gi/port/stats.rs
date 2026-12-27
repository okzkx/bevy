//! GI 控制面指标读数：`gi_stats`（零竞态异步缓存快照 + 类型化 UBO 解码）、
//! `scgi_stats`（全分辨率辐照度稀疏统计）与 `scgi_low_probe`（1/4 屏目标单块探针）。

use bevy::prelude::*;
use serde_json::{json, Value};

use ash_common::bytes::half_to_f32;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::device::one_shot_readback::{readback_buffer_range, readback_image_region};
use ash_render_core::core::frame_pool::FramePool;
use ash_render_core::core::port_error::{
    port_f16_at as f16_at, port_internal as internal_err, port_res as res, port_u32_at as u32_at,
    PortError,
};
use ash_render_core::feature_pass::RenderFeatureHost;
use ash_render_core::stats::perf_ledger::PerfLedger;
use crate::gi::config::volume::GI_INV_PRE_EXPOSURE;
use crate::gi::config::{GiGateTier, GiSettings, STATIC_FRAMES_TO_FREEZE};
use crate::gi::gi_feature::GiFeature;
use crate::gi::resources::{
    unpack_surface_cache_uniforms, COUNTER_ALLOC, COUNTER_DEFRAG_MOVED, COUNTER_EST_BOUNCE_HITS,
    COUNTER_EST_BOUNCE_MISSES, COUNTER_EST_BOUNCE_REQUESTS, COUNTER_EST_HITS, COUNTER_EST_PATCHES,
    COUNTER_EST_RAYS, COUNTER_EST_SAMPLES, COUNTER_FAILED, COUNTER_FREED,
    COUNTER_SCREEN_SEED_ATTEMPTS, COUNTER_SEED_ACCEPT, COUNTER_STAT_ACTIVE, COUNTER_STAT_CONVERGED,
    COUNTER_STAT_ESTIMATED, COUNTER_STAT_VARIANCE_Q10, GI_EMISSIVE_CAPACITY,
    GI_LIGHT_SAMPLE_CAPACITY, GI_LIGHT_SAMPLE_SIZE, GI_UBO_SIZE, RING_ACTIVE, RING_CONFIGS,
    RING_FLIP, RING_WATERMARK,
};

use super::commands::settings_json;

/// 供外置编辑器与快照面板只读展示的 GI 异步统计摘要（与 BRP `gi_stats` 同源，零额外 GPU 回读）。
#[derive(Clone, Copy, Debug, Default)]
pub struct GiUiSnapshot {
    pub active_patches: u32,
    pub capacity: u32,
    pub active_checked: u32,
    pub converged_patches: u32,
    pub est_patches: u32,
    pub est_rays: u32,
    pub bounce_hits: u32,
    pub bounce_misses: u32,
    pub emissive_triangles: u32,
    pub emissive_capacity: u32,
    pub emissive_overflow: bool,
    pub gate_frozen: bool,
}

fn invalid_params(msg: impl Into<String>) -> PortError {
    PortError::invalid_params(msg)
}

/// 供快照接口只读查询 GI 异步统计摘要（经 `RenderFeatureHost` 解耦查靶）。
#[must_use]
pub fn ui_snapshot(host: &RenderFeatureHost) -> Option<GiUiSnapshot> {
    let tables = host.feature::<GiFeature>()?.gpu().tables();
    let ring = tables.cached_ring();
    let counters = tables.cached_counters();
    let emissive_raw = tables.cached_emissive_meta()[0];
    Some(GiUiSnapshot {
        active_patches: ring[RING_ACTIVE],
        capacity: tables.config().capacity,
        active_checked: counters[COUNTER_STAT_ACTIVE],
        converged_patches: counters[COUNTER_STAT_CONVERGED],
        est_patches: counters[COUNTER_EST_PATCHES],
        est_rays: counters[COUNTER_EST_RAYS],
        bounce_hits: counters[COUNTER_EST_BOUNCE_HITS],
        bounce_misses: counters[COUNTER_EST_BOUNCE_MISSES],
        emissive_triangles: emissive_raw.min(GI_EMISSIVE_CAPACITY),
        emissive_capacity: GI_EMISSIVE_CAPACITY,
        emissive_overflow: emissive_raw > GI_EMISSIVE_CAPACITY,
        gate_frozen: tables.gate().frozen,
    })
}

/// 供昼夜校色读取相机上半球纯几何天空开放度（经 `RenderFeatureHost` 解耦查靶）。
#[must_use]
pub fn camera_sky_openness(host: &RenderFeatureHost) -> Option<f32> {
    host.feature::<GiFeature>()
        .and_then(GiFeature::camera_sky_openness)
}

/// `ash_renderer/gi_stats`：读异步收割的池水位/计数器、同步后类型化 UBO、光源采样有效数与只读性能账本耗时。
///
/// # Errors
/// 帧槽等待、UBO 解码或光源采样清单回读失败。
pub fn read_gi_stats(world: &mut World) -> Result<Value, PortError> {
    let settings = world
        .get_resource::<GiSettings>()
        .map_or_else(GiSettings::default, |s| *s);
    let frames = res::<FramePool>(world)?;
    let host = res::<RenderFeatureHost>(world)?;
    let tables = host
        .feature::<GiFeature>()
        .ok_or_else(|| PortError::internal("RenderFeatureHost 中缺少 GiFeature"))?
        .gpu()
        .tables();
    let slot = tables
        .active_gi_frame()
        .map(|(f, _)| f.slot)
        .unwrap_or_else(|| frames.current_index());
    // 读取该槽 UBO 与设备侧光源采样前先等对应帧槽 fence 完成，消除在飞竞争。
    frames
        .wait_slot_fence(slot)
        .map_err(internal_err("等待 GI 帧槽 fence 失败"))?;

    let mut ubo_bytes = [0u8; GI_UBO_SIZE as usize];
    tables
        .ubo_ref(slot)
        .read(0, &mut ubo_bytes)
        .map_err(internal_err("GI UBO 读失败"))?;
    let ubo_data = unpack_surface_cache_uniforms(&ubo_bytes)
        .ok_or_else(|| internal_err("GI UBO 长度不足")("GI UBO 解码失败"))?;
    let ring = tables.cached_ring();
    let counters = tables.cached_counters();
    let emissive_meta = tables.cached_emissive_meta();
    let memory = tables.memory();
    let config = tables.config();
    let gate = tables.gate();
    let emissive_build = tables.emissive_build_stat();
    let light_samples_handle = tables.light_samples_handle(slot);

    let flip = ring[RING_FLIP] as usize;
    let ring_start = ring[RING_CONFIGS + flip * 4];
    let ring_count = ring[RING_CONFIGS + flip * 4 + 1];
    let active = ring[RING_ACTIVE];
    let watermark = ring[RING_WATERMARK];
    // 只读消费 PerfLedger 最近完整样本，不调用 GpuTimer::fetch_frame 避免破坏性清空计时环。
    let latest_perf = world
        .get_resource::<PerfLedger>()
        .and_then(PerfLedger::latest);
    let (gi_ms, world_prep_ms, estimate_ms, world_filter_ms, screen_ms, tlas_ms) =
        match latest_perf {
            Some(s) => (
                s.gpu_gi_ms,
                s.gpu_gi_world_prep_ms,
                s.gpu_gi_estimate_ms,
                s.gpu_gi_world_filter_ms,
                s.gpu_gi_screen_ms,
                s.gpu_gi_tlas_ms,
            ),
            None => (0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
        };

    let light_count = ubo_data.light_count;
    let light_sample_total = ubo_data.light_sample_count;
    let mut light_sample_valid = 0u32;
    if light_sample_total > 0 {
        let count = light_sample_total.min(GI_LIGHT_SAMPLE_CAPACITY) as usize;
        let mut bytes = vec![0u8; count * GI_LIGHT_SAMPLE_SIZE as usize];
        let ctx = res::<Context>(world)?;
        readback_buffer_range(ctx, light_samples_handle, 0, &mut bytes)
            .map_err(internal_err("光源侧清单读失败"))?;
        for i in 0..count {
            let base = i * GI_LIGHT_SAMPLE_SIZE as usize + 52;
            if u32_at(&bytes, base)? == 1 {
                light_sample_valid += 1;
            }
        }
    }

    let samples_effective = ubo_data.samples;
    let stride = ubo_data.estimation_stride;
    let budget_active = ubo_data.estimation_active;
    let gate_on = ubo_data.scene_gate[0] != 0;
    let dirty_boxes = ubo_data.scene_gate[2];
    let active_checked = counters[COUNTER_STAT_ACTIVE];
    let converged_patches = counters[COUNTER_STAT_CONVERGED];
    let estimated_patches = counters[COUNTER_STAT_ESTIMATED];
    let variance_q10 = counters[COUNTER_STAT_VARIANCE_Q10];
    let converged_ratio = if active_checked == 0 {
        0.0
    } else {
        f64::from(converged_patches) / f64::from(active_checked)
    };
    let variance_mean = if estimated_patches == 0 {
        0.0
    } else {
        f64::from(variance_q10) / (1024.0 * f64::from(estimated_patches))
    };
    let cell_count = config.cell_count().max(1);
    Ok(json!({
        "enabled": settings.enabled,
        "supported": true,
        "settings": settings_json(&settings),
        "slot": slot,
        "pool": {
            "active": active,
            "watermark": watermark,
            "capacity": config.capacity,
            "ring_start": ring_start,
            "ring_count": ring_count,
            "flip": ring[RING_FLIP],
        },
        "counters": {
            "alloc": counters[COUNTER_ALLOC],
            "failed": counters[COUNTER_FAILED],
            "freed": counters[COUNTER_FREED],
            "defrag_moved": counters[COUNTER_DEFRAG_MOVED],
        },
        "estimation": {
            "rays": counters[COUNTER_EST_RAYS],
            "hits": counters[COUNTER_EST_HITS],
            "bounce_requests": counters[COUNTER_EST_BOUNCE_REQUESTS],
            "bounce_hits": counters[COUNTER_EST_BOUNCE_HITS],
            "bounce_misses": counters[COUNTER_EST_BOUNCE_MISSES],
            "samples_effective": samples_effective,
            "warmup_effective": ubo_data.warmup,
            "stride": stride,
            "rotation_denominator": stride,
            "budget_active": budget_active,
            "active_checked": active_checked,
            "converged_patches": converged_patches,
            "converged_ratio": converged_ratio,
            "variance_mean": variance_mean,
            "patches": counters[COUNTER_EST_PATCHES],
            "samples": counters[COUNTER_EST_SAMPLES],
            "patch_incremental": gate_on,
            "dirty_boxes": dirty_boxes,
        },
        "emissive_triangles": emissive_meta[0].min(GI_EMISSIVE_CAPACITY),
        "emissive_overflow": emissive_meta[1],
        "emissive_culled": emissive_meta[2],
        "mask_alpha_test": settings.mask_alpha_test,
        "light_samples": {
            "lights": light_count,
            "count": light_sample_total,
            "valid": light_sample_valid,
        },
        "seed": {
            "accept": counters[COUNTER_SEED_ACCEPT],
            "attempts": counters[COUNTER_SCREEN_SEED_ATTEMPTS],
            "accept_rate": if counters[COUNTER_SCREEN_SEED_ATTEMPTS] == 0 {
                0.0
            } else {
                f64::from(counters[COUNTER_SEED_ACCEPT])
                    / f64::from(counters[COUNTER_SCREEN_SEED_ATTEMPTS])
            },
            "patch_seeding": settings.patch_seeding,
        },
        "quality": settings.quality.name(),
        "bounce_alloc": settings.bounce_alloc,
        "force_update": settings.force_update,
        "patches": active,
        "cells": config.cell_count(),
        "cell_occupancy": f64::from(active) / cell_count as f64,
        "memory": {
            "cell_bytes": memory.cell_bytes,
            "patch_bytes": memory.patch_bytes,
            "misc_bytes": memory.misc_bytes,
            "total_bytes": memory.total(),
        },
        "gi_ms": gi_ms,
        "timings_ms": {
            "total": gi_ms,
            "world_prep": world_prep_ms,
            "estimate": estimate_ms,
            "world_filter": world_filter_ms,
            "screen": screen_ms,
            "tlas": tlas_ms,
        },
        "gate": {
            "frozen": gate.frozen,
            "tier": match gate.tier {
                GiGateTier::Full => "full",
                GiGateTier::Frozen => "frozen",
            },
            "world_settled": gate.world_settled,
            "converged": gate.converged,
            "camera_static": gate.camera_static,
            "env_static": gate.env_static,
            "light_static": gate.light_static,
            "scene_clean": gate.scene_clean,
            "settings_static": gate.settings_static,
            "history_ready": gate.history_ready,
            "debug_view": gate.debug_view,
            "env_bake": gate.env_bake,
            "static_frames": gate.static_frames,
            "static_frames_to_freeze": STATIC_FRAMES_TO_FREEZE,
            "frames_since_full": gate.frames_since_full,
            "last_full_frame": gate.last_full_frame,
            "skipped_total": gate.skipped_total,
            "refresh_interval": gate.refresh_interval,
        },
        "emissive_build": {
            "incremental": emissive_build.incremental,
            "changed": emissive_build.changed,
            "full_frames": emissive_build.full_frames,
            "incremental_frames": emissive_build.incremental_frames,
        },
    }))
}

/// `scgi_stats` 参数：stride 缺省 8；roi = [x, y, width, height]，缺省全图。
#[derive(serde::Deserialize, Default)]
pub struct ScgiStatsParams {
    #[serde(default)]
    stride: Option<u32>,
    #[serde(default)]
    roi: Option<[u32; 4]>,
}

/// `ash_renderer/scgi_stats`：读回全分辨率辐照度，报覆盖率与 L0 量级。
///
/// # Errors
/// GI 关、目标未建或读回失败。
pub fn read_scgi_stats(p: ScgiStatsParams, world: &mut World) -> Result<Value, PortError> {
    let stride = p.stride.unwrap_or(8).clamp(1, 64);
    let settings = world
        .get_resource::<GiSettings>()
        .map_or_else(GiSettings::default, |s| *s);
    if !settings.enabled {
        return Ok(json!({ "enabled": false }));
    }
    let Some(ctx) = world.get_resource::<Context>() else {
        return Err(internal_err("Context 缺席——初始化链未插入")(
            "scgi_stats 需要 Context",
        ));
    };
    let Some(gi_gpu) = world
        .get_resource::<RenderFeatureHost>()
        .and_then(|host| host.feature::<GiFeature>())
        .map(GiFeature::gpu)
    else {
        return Err(invalid_params("SCGI 目标资源缺席——初始化链未插入"));
    };
    let scgi = gi_gpu.scgi();
    let extent = scgi.full_extent();
    if extent.width == 0 || extent.height == 0 {
        return Err(invalid_params("SCGI 目标还没建（尺寸 0）"));
    }
    if !scgi.initialized() {
        return Ok(json!({ "enabled": true, "ready": false, "reason": "not_ready" }));
    }
    if let Some(pool) = world.get_resource::<FramePool>() {
        pool.wait_all_inflight()
            .map_err(internal_err("等待在飞帧完成失败"))?;
    }
    let bytes = scgi
        .readback_irradiance(ctx)
        .map_err(internal_err("SCGI 辐照度读回失败"))?;
    let width = extent.width as usize;
    let [x, y, w, h] = p.roi.unwrap_or([0, 0, extent.width, extent.height]);
    if w == 0 || h == 0 || x >= extent.width || y >= extent.height {
        return Err(invalid_params(
            "roi 必须是图内非空矩形 [x, y, width, height]",
        ));
    }
    let end_x = x.saturating_add(w).min(extent.width) as usize;
    let end_y = y.saturating_add(h).min(extent.height) as usize;
    let mut covered = 0u64;
    let mut sampled = 0u64;
    let mut sum_l0 = [0.0f64; 3];
    let mut sum_covered_l0 = [0.0f64; 3];
    let mut max_l0 = 0.0f32;
    let mut max_alpha = 0.0f32;
    let mut sum_alpha = 0.0f64;
    let mut non_finite = 0u64;
    let mut negative = 0u64;
    let step = stride as usize;
    for py in (y as usize..end_y).step_by(step) {
        for px in (x as usize..end_x).step_by(step) {
            let base = (py * width + px) * 8;
            if base + 8 > bytes.len() {
                continue;
            }
            let channel = |i: usize| {
                half_to_f32(u16::from_le_bytes([
                    bytes[base + i * 2],
                    bytes[base + i * 2 + 1],
                ]))
            };
            let rgb = [
                channel(0) * GI_INV_PRE_EXPOSURE,
                channel(1) * GI_INV_PRE_EXPOSURE,
                channel(2) * GI_INV_PRE_EXPOSURE,
            ];
            let alpha = channel(3);
            if !alpha.is_finite() || rgb.iter().any(|v| !v.is_finite()) {
                non_finite += 1;
                continue;
            }
            if rgb.iter().any(|v| *v < 0.0) {
                negative += 1;
            }
            sampled += 1;
            sum_alpha += f64::from(alpha);
            max_alpha = max_alpha.max(alpha);
            for (c, v) in rgb.iter().enumerate() {
                sum_l0[c] += f64::from(*v);
            }
            if alpha > 0.001 {
                covered += 1;
                for (c, v) in rgb.iter().enumerate() {
                    sum_covered_l0[c] += f64::from(*v);
                }
                max_l0 = max_l0.max(rgb[0].max(rgb[1]).max(rgb[2]));
            }
        }
    }
    if sampled == 0 {
        return Err(internal_err("SCGI 辐照度读回为空")(
            "scgi_stats 采样数为 0",
        ));
    }
    let n = sampled as f64;
    let covered_f = covered.max(1) as f64;
    Ok(json!({
        "enabled": true,
        "extent": { "width": extent.width, "height": extent.height },
        "stride": stride,
        "sampled": sampled,
        "roi": [x, y, end_x as u32 - x, end_y as u32 - y],
        "non_finite": non_finite,
        "negative": negative,
        "coverage": covered as f64 / n,
        "alpha": { "mean": sum_alpha / n, "max": max_alpha },
        "l0_all_mean": [sum_l0[0] / n, sum_l0[1] / n, sum_l0[2] / n],
        "l0_covered_mean": [
            sum_covered_l0[0] / covered_f,
            sum_covered_l0[1] / covered_f,
            sum_covered_l0[2] / covered_f,
        ],
        "l0_covered_max": max_l0,
        "scgi": settings.scgi,
        "ibl_intensity_note": "l0_* 是物理单位辐照度；常量天空 L=1 时理论值应 ≈ π",
    }))
}

/// `scgi_low_probe` 参数：全分辨率像素坐标（读它所属的 1/4 块）。
#[derive(serde::Deserialize, Default)]
pub struct ScgiLowProbeParams {
    #[serde(default)]
    pixel: Option<[u32; 2]>,
}

/// `ash_renderer/scgi_low_probe`：读回某像素所属 1/4 块的 L0/L1 原始内容（双缓冲各一份）。
///
/// # Errors
/// GI 关、目标未建或读回失败。
pub fn read_scgi_low_probe(p: ScgiLowProbeParams, world: &mut World) -> Result<Value, PortError> {
    let pixel = p
        .pixel
        .ok_or_else(|| invalid_params("scgi_low_probe 需要 pixel = [x, y]"))?;
    let settings = world
        .get_resource::<GiSettings>()
        .map_or_else(GiSettings::default, |s| *s);
    if !settings.enabled {
        return Ok(json!({ "enabled": false }));
    }
    let Some(ctx) = world.get_resource::<Context>() else {
        return Err(internal_err("Context 缺席——初始化链未插入")(
            "scgi_low_probe 需要 Context",
        ));
    };
    let Some(gi_gpu) = world
        .get_resource::<RenderFeatureHost>()
        .and_then(|host| host.feature::<GiFeature>())
        .map(GiFeature::gpu)
    else {
        return Err(invalid_params("SCGI 目标资源缺席——初始化链未插入"));
    };
    let scgi = gi_gpu.scgi();
    let low = scgi.low_extent();
    let full = scgi.full_extent();
    if low.width == 0 || low.height == 0 {
        return Err(invalid_params("SCGI 目标还没建（尺寸 0）"));
    }
    if pixel[0] >= full.width || pixel[1] >= full.height {
        return Err(invalid_params("pixel 超出全分辨率画面"));
    }
    if !scgi.initialized() {
        return Ok(json!({ "enabled": true, "ready": false, "reason": "not_ready" }));
    }
    if let Some(pool) = world.get_resource::<FramePool>() {
        pool.wait_all_inflight()
            .map_err(internal_err("等待在飞帧完成失败"))?;
    }
    let block = ash::vk::Offset2D {
        x: (pixel[0] / 4).min(low.width - 1) as i32,
        y: (pixel[1] / 4).min(low.height - 1) as i32,
    };
    let one = ash::vk::Extent2D {
        width: 1,
        height: 1,
    };
    let read = |image: ash::vk::Image, bytes_per_texel: u64| {
        readback_image_region(
            ctx,
            image,
            ash::vk::ImageAspectFlags::COLOR,
            ash::vk::ImageLayout::GENERAL,
            block,
            one,
            bytes_per_texel,
        )
        .map_err(internal_err("1/4 目标读回失败"))
    };
    let active_gi = res::<RenderFeatureHost>(world)?
        .feature::<GiFeature>()
        .ok_or_else(|| PortError::internal("RenderFeatureHost 中缺少 GiFeature"))?
        .gpu()
        .tables()
        .active_gi_frame();
    let parity = active_gi.map(|(f, _)| f.frame_index & 1);
    let mut buffers = Vec::with_capacity(2);
    for index in 0..2 {
        let l0_raw = read(scgi.low_l0_image(index), 8)?;
        let [l1x_img, l1y_img, l1z_img] = scgi.low_l1_images(index);
        let l1x_raw = read(l1x_img, 4)?;
        let l1y_raw = read(l1y_img, 4)?;
        let l1z_raw = read(l1z_img, 4)?;
        let mut rgba = [0.0f32; 4];
        for (i, slot) in rgba.iter_mut().enumerate() {
            *slot = f16_at(&l0_raw, i * 2)?;
        }
        let l0_phys = [
            rgba[0] * GI_INV_PRE_EXPOSURE,
            rgba[1] * GI_INV_PRE_EXPOSURE,
            rgba[2] * GI_INV_PRE_EXPOSURE,
        ];
        let role = match parity {
            Some(p) if p as usize == index => "current_hist",
            Some(_) => "prev_hist",
            None => "unknown",
        };
        buffers.push(json!({
            "role": role,
            "l0": l0_phys,
            "coverage": rgba[3],
            "l1x": [l1x_raw[0], l1x_raw[1], l1x_raw[2], l1x_raw[3]],
            "l1y": [l1y_raw[0], l1y_raw[1], l1y_raw[2], l1y_raw[3]],
            "l1z": [l1z_raw[0], l1z_raw[1], l1z_raw[2], l1z_raw[3]],
            "l1_decoded": {
                "x": decode_l1_axis(&l1x_raw, l0_phys),
                "y": decode_l1_axis(&l1y_raw, l0_phys),
                "z": decode_l1_axis(&l1z_raw, l0_phys),
            },
        }));
    }
    Ok(json!({
        "pixel": pixel,
        "block": [block.x, block.y],
        "low_extent": { "width": low.width, "height": low.height },
        "frozen": active_gi.is_some_and(|(_, frozen)| frozen),
        "parity": parity,
        "current_hist": parity,
        "prev_hist": parity.map(|p| 1 - p),
        "buffers": buffers,
    }))
}

/// 将 8-bit UNORM 编码的 L1 单轴三通道（`128/255` 零点、`0.25` 缩放）还原为物理单位 RGB 向量。
#[must_use]
pub(crate) fn decode_l1_axis(raw: &[u8], l0_phys: [f32; 3]) -> [f32; 3] {
    const ZERO_CODE: f32 = 128.0 / 255.0;
    const INV_SCALE: f32 = 4.0;
    [0, 1, 2].map(|c| {
        let enc = f32::from(raw.get(c).copied().unwrap_or(128)) / 255.0;
        l0_phys[c] * ((enc - ZERO_CODE) * INV_SCALE)
    })
}
