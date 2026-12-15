//! 光源分簇控制面：收口 `light_spawn` / `light_update` / `light_remove` / `light_stats` /
//! `cluster_census` 的全部灯表写操作与 GPU 计数回读对照。

use bevy::prelude::*;
use serde_json::{json, Value};

use crate::render::core::device::context::Context;
use crate::render::core::port_error::{
    port_internal as internal_err, port_res as res, port_res_mut as res_mut, PortError,
};
use crate::render::passes::lighting::cluster::{cluster_reference, ClusterGrid};
use crate::render::passes::lighting::lighting_gpu::LightingGpu;
use crate::render::resident::tables::light_record::{
    LightRecord, SpotLightDesc, LIGHT_FLAG_SHADOW, LIGHT_TYPE_POINT, LIGHT_TYPE_SHIFT,
    LIGHT_TYPE_SPOT,
};

fn invalid_params(msg: impl Into<String>) -> PortError {
    PortError::invalid_params(msg)
}

/// 光源注入公共参数（spawn 全量必填；update 全量可选——逐项合并；支持点光/聚光）。
#[derive(serde::Deserialize)]
pub struct LightParams {
    pos: Option<[f32; 3]>,
    radius: Option<f32>,
    color: Option<[f32; 3]>,
    intensity: Option<f32>,
    /// shadow 标志位（写入灯表 flags）。
    shadow: Option<bool>,
    /// 光源类型："point"（默认）或 "spot"。
    #[serde(rename = "type")]
    kind: Option<String>,
    /// 聚光照射方向（世界向量，自动归一化）。
    dir: Option<[f32; 3]>,
    /// 聚光内锥角（度）。
    inner_angle_deg: Option<f32>,
    /// 聚光外锥角（度）。
    outer_angle_deg: Option<f32>,
}

impl LightParams {
    fn merge_onto(self, record: &mut LightRecord) {
        if let Some(pos) = self.pos {
            record.pos_radius[..3].copy_from_slice(&pos);
        }
        if let Some(radius) = self.radius {
            record.pos_radius[3] = radius;
        }
        if let Some(color) = self.color {
            record.color_intensity[..3].copy_from_slice(&color);
        }
        if let Some(intensity) = self.intensity {
            record.color_intensity[3] = intensity;
        }
        match self.shadow {
            Some(true) => record.flags |= LIGHT_FLAG_SHADOW,
            Some(false) => record.flags &= !LIGHT_FLAG_SHADOW,
            None => {}
        }
        if let Some(kind) = self.kind.as_deref() {
            let code = if kind.eq_ignore_ascii_case("spot") {
                LIGHT_TYPE_SPOT
            } else {
                LIGHT_TYPE_POINT
            };
            record.flags = (record.flags & !(0xFF << LIGHT_TYPE_SHIFT)) | (code << LIGHT_TYPE_SHIFT);
        }
        if let Some(d) = self.dir {
            let v = Vec3::from_array(d).normalize_or(Vec3::NEG_Y);
            record.dir = [v.x, v.y, v.z, 0.0];
        }
        if let Some(outer_deg) = self.outer_angle_deg {
            let outer = outer_deg.to_radians().clamp(0.01, std::f32::consts::FRAC_PI_2 - 0.01);
            record.cos_outer = bevy::math::ops::cos(outer);
            if record.cos_inner < record.cos_outer {
                record.cos_inner = record.cos_outer;
            }
        }
        if let Some(inner_deg) = self.inner_angle_deg {
            let inner = inner_deg.to_radians().clamp(0.0, std::f32::consts::FRAC_PI_2 - 0.01);
            record.cos_inner = bevy::math::ops::cos(inner).max(record.cos_outer);
        }
    }
}

/// `ash_renderer/light_spawn`：spawn 一盏点光进常驻表，返回槽号（cluster
/// 列表引用的稳定身份）。写入后下帧起生效（脏行增量重写）。
///
/// # Errors
/// 参数缺失 / 半径非正 / 容量耗尽（显式报错不截断）。
pub fn spawn_light_port(p: LightParams, world: &mut World) -> Result<Value, PortError> {
    let mut lighting = res_mut::<LightingGpu>(world)?;
    let table = lighting.clusters_mut();
    let pos = p
        .pos
        .ok_or_else(|| invalid_params("params 缺失：需要 pos（光源世界位置）"))?;
    let color = p
        .color
        .ok_or_else(|| invalid_params("params 缺失：需要 color（线性 RGB）"))?;
    let radius = p.radius.unwrap_or(10.0); // 缺省作用半径（米）
    let intensity = p.intensity.unwrap_or(10.0);
    if radius <= 0.0 {
        return Err(invalid_params(format!(
            "radius {radius} 非正——作用半径必须大于 0"
        )));
    }
    let mut record = if p.kind.as_deref().is_some_and(|k| k.eq_ignore_ascii_case("spot")) {
        let dir = p
            .dir
            .map(|d| Vec3::from_array(d).normalize_or(Vec3::NEG_Y))
            .unwrap_or(Vec3::NEG_Y);
        let outer = p.outer_angle_deg.unwrap_or(35.0).to_radians();
        let inner = p.inner_angle_deg.unwrap_or(20.0).to_radians();
        LightRecord::spot(SpotLightDesc {
            pos,
            radius,
            color,
            intensity,
            dir: dir.to_array(),
            inner_angle: inner,
            outer_angle: outer,
            shadow: false,
        })
    } else {
        LightRecord::point(pos, radius, color, intensity, false)
    };
    // 其余项已写入，这里只为合并 shadow 标志
    p.merge_onto(&mut record);
    let slot = table
        .spawn_light(record)
        .map_err(internal_err("光源 spawn 失败"))?;
    debug!("BRP spawn 点光 → 常驻表槽 {slot}（radius {radius}）");
    Ok(json!({ "slot": slot, "count": table.light_count() }))
}

/// `ash_renderer/light_update` 参数：槽号 + 逐项可选合并。
#[derive(serde::Deserialize)]
pub struct LightUpdateParams {
    slot: u32,
    #[serde(flatten)]
    changes: LightParams,
}

/// `ash_renderer/light_update`：原位改一盏灯的参数（槽号不变——cluster 列表
/// 引用稳定，改内容不换槽）。写入后下帧起生效。
///
/// # Errors
/// 参数不合法 / 槽号不在场。
pub fn update_light_port(p: LightUpdateParams, world: &mut World) -> Result<Value, PortError> {
    let mut lighting = res_mut::<LightingGpu>(world)?;
    let table = lighting.clusters_mut();
    let mut record = table
        .light_record(p.slot)
        .ok_or_else(|| invalid_params(format!("光源槽 {} 不在场", p.slot)))?;
    p.changes.merge_onto(&mut record);
    table
        .update_light(p.slot, record)
        .map_err(internal_err("光源 update 失败"))?;
    Ok(json!({ "slot": p.slot }))
}

/// `ash_renderer/light_remove`：回收一盏灯（槽清零入 free list，cluster 列表
/// 下一帧起不再命中）。
///
/// # Errors
/// 参数不合法 / 槽号不在场。
pub fn remove_light_port(slot: u32, world: &mut World) -> Result<Value, PortError> {
    let mut lighting = res_mut::<LightingGpu>(world)?;
    let table = lighting.clusters_mut();
    struct P { slot: u32 }
    let p = P { slot };
    table
        .remove_light(p.slot)
        .map_err(internal_err("光源 remove 失败"))?;
    Ok(json!({ "slot": p.slot, "count": table.light_count() }))
}

/// `ash_renderer/light_stats`：常驻表读数（在场槽/记录镜像/账面）——census
/// 前置核对与灯表对照源。
///
/// # Errors
/// 灯表资源缺席（系统参数校验失败，bevy_remote 回 internal）。
pub fn read_light_stats(world: &World) -> Result<Value, PortError> {
    let lighting = res::<LightingGpu>(world)?;
    let table = lighting.clusters();
    let lights: Vec<Value> = table
        .active_light_slots()
        .into_iter()
        .filter_map(|slot| {
            table.light_record(slot).map(|r| {
                json!({
                    "slot": slot,
                    "pos": [r.pos_radius[0], r.pos_radius[1], r.pos_radius[2]],
                    "radius": r.pos_radius[3],
                    "color": [r.color_intensity[0], r.color_intensity[1], r.color_intensity[2]],
                    "intensity": r.color_intensity[3],
                    "shadow": r.flags & LIGHT_FLAG_SHADOW != 0,
                    "type": r.light_type(),
                })
            })
        })
        .collect();
    Ok(json!({
        "count": table.light_count(),
        "active": lights.len(),
        "capacity": 256, // 灯表容量（= render 内 LIGHT_STORE_CAPACITY，未导出）
        "dirty": table.light_dirty_count(),
        "dirty_writes_total": table.light_dirty_writes_total(),
        "lights": lights,
    }))
}

/// `ash_renderer/cluster_census`：cluster 光源列表对照读数口。
/// GPU 侧 = 帧槽 0 的 cluster_counts + 透明行计数；CPU 参照 = [`cluster_reference`]
/// 同公式现算。逐 cluster 计数对照，mismatch 清单截断前 16 条。
///
/// # Errors
/// 相机缺席 / 计数读失败。
pub fn read_cluster_census(
    view_proj: Mat4,
    transparent_rows: u32,
    world: &mut World,
) -> Result<Value, PortError> {
    // 渲染目标 extent：cluster 网格与对照共用，随 swapchain 重建
    // 光源读数走转发方法：一次只读借用取 extent / light_count / 记录镜像
    let (extent, light_count, lights) = {
        let lighting = res::<LightingGpu>(world)?;
        let table = lighting.clusters();
        let light_count = table.light_count();
        let lights = (0..light_count)
            .map(|slot| table.light_record(slot).unwrap_or(LightRecord::DEAD))
            .collect::<Vec<LightRecord>>();
        (table.extent(), light_count, lights)
    };
    let inv_view_proj = view_proj.inverse();
    let (grid, gpu_counts): (ClusterGrid, Vec<u32>) = {
        let ctx = res::<Context>(world)?;
        let lighting = res::<LightingGpu>(world)?;
        let slot = lighting
            .last_submitted_slot()
            .ok_or_else(|| PortError::Internal("尚未完成任一帧 cluster_build 提交".into()))?;
        let clusters = lighting.clusters();
        let grid = clusters.grid();
        let counts = clusters
            .readback_counts(ctx, slot)
            .map_err(internal_err("cluster 计数读失败"))?;
        (grid, counts)
    };
    let ref_lists = cluster_reference(view_proj, inv_view_proj, extent, grid, &lights);
    let mut mismatch = Vec::new();
    let mut mismatch_count = 0usize;
    let mut total_gpu = 0u64;
    let mut total_cpu = 0u64;
    for (ci, (gpu, cpu)) in gpu_counts.iter().zip(&ref_lists).enumerate() {
        total_gpu += u64::from(*gpu);
        total_cpu += cpu.len() as u64;
        if (*gpu as usize) != cpu.len() {
            mismatch_count += 1;
            if mismatch.len() < 16 {
                mismatch.push(json!({ "cluster": ci, "gpu": gpu, "cpu": cpu.len() }));
            }
        }
    }
    Ok(json!({
        "grid": [grid.tiles_x, grid.tiles_y, grid.slices],
        "light_count": light_count,
        "transparent_rows_gpu": transparent_rows,
        "total_assignments_gpu": total_gpu,
        "total_assignments_cpu": total_cpu,
        "mismatch_clusters": mismatch_count,
        "mismatch_sample": mismatch,
        "match": mismatch_count == 0 && total_gpu == total_cpu,
    }))
}

