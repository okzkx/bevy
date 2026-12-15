//! 级联阴影控制面：收口 `shadow_set` / `shadow_compact_set` 与 `shadow_stats` 的 GPU 侧
//! UBO / 标记环 / 压缩计数回读与字节解码（消除协议层硬编码 UBO 偏移）。

use bevy::math::Vec4;
use bevy::prelude::*;

use crate::render::core::device::context::MAX_FRAMES_IN_FLIGHT;
use crate::render::core::port_error::{
    port_f32_at as f32_at, port_read_buffer as read_buffer, port_res as res,
    port_res_mut as res_mut, port_u32_at as u32_at, PortError,
};
use crate::render::resident::tables::instance_table::{InstanceTable, OBJECT_TABLE_CAPACITY};
use crate::render::stats::perf_ledger::{PerfLedger, ShadowGpuTimings};

use super::shadow_cascades::{ShadowSettings, SHADOW_CASCADES, SHADOW_UBO_SIZE};
use super::shadow_gpu::ShadowGpu;
use super::shadow_map::SHADOW_COUNTS_SIZE;

/// AABB 与六平面视锥的保守可见判定（与 `cull.wgsl` 逐位同语义，避免反向依赖 `visibility`）。
fn aabb_in_frustum(planes: &[Vec4; 6], min: Vec3, max: Vec3) -> bool {
    !planes.iter().any(|&plane| {
        let p = Vec3::new(
            if plane.x >= 0.0 { max.x } else { min.x },
            if plane.y >= 0.0 { max.y } else { min.y },
            if plane.z >= 0.0 { max.z } else { min.z },
        );
        plane.truncate().dot(p) + plane.w < 0.0
    })
}

// shadow UBO 字节偏移：与 `ShadowUniformsLayout` 同模块内维护，不再外泄给协议层。
const UBO_PLANES: usize = 256;
const UBO_SPLITS: usize = 640;
const UBO_TEXEL_WORLD: usize = 704;
const UBO_INV_SPAN: usize = 720;

/// 单个级联的 GPU 读回与 CPU 参照对照结果。
pub struct ShadowCascadeStats {
    pub gpu_visible: u32,
    pub cpu_visible: u32,
    pub mismatches: u32,
    pub view_proj: Vec<Vec<f32>>,
    pub texel_world: f32,
    pub inv_span: f32,
    pub planes: Vec<[f32; 4]>,
}

/// 单个帧槽的阴影回读快照。
pub struct ShadowSlotStats {
    pub slot: usize,
    pub splits: Vec<f32>,
    pub compact: bool,
    pub opaque_commands: Vec<u32>,
    pub mask_commands: Vec<u32>,
    pub cascades: Vec<ShadowCascadeStats>,
}

/// `shadow_stats` 的纯数据快照（零 GPU 句柄）。
pub struct ShadowStatsSnapshot {
    pub enabled: bool,
    pub force_update: bool,
    pub bound: u32,
    pub timings_ms: ShadowGpuTimings,
    pub slots: Vec<ShadowSlotStats>,
}

/// `shadow_set` 请求参数（增量更新，`enabled` / `force_update` 均可选）。
#[derive(Default, Clone, Copy)]
pub struct ShadowSetParams {
    pub enabled: Option<bool>,
    pub force_update: Option<bool>,
}

/// `shadow_set` 写后返回快照。
#[derive(Clone, Copy)]
pub struct ShadowSetResult {
    pub enabled: bool,
    pub previous: bool,
    pub force_update: bool,
    pub previous_force_update: bool,
}

/// 设置阴影总开关，返回修改前的值。
pub fn apply_shadow_enabled(world: &mut World, enabled: bool) -> Result<bool, PortError> {
    let mut settings = res_mut::<ShadowSettings>(world)?;
    Ok(std::mem::replace(&mut settings.enabled, enabled))
}

/// 应用 `shadow_set` 参数（开关与强制每帧更新），返回前后值。
pub fn apply_shadow_settings(
    world: &mut World,
    params: ShadowSetParams,
) -> Result<ShadowSetResult, PortError> {
    let mut settings = res_mut::<ShadowSettings>(world)?;
    let previous = settings.enabled;
    let previous_force_update = settings.force_update;
    if let Some(enabled) = params.enabled {
        settings.enabled = enabled;
    }
    if let Some(force_update) = params.force_update {
        settings.force_update = force_update;
    }
    Ok(ShadowSetResult {
        enabled: settings.enabled,
        previous,
        force_update: settings.force_update,
        previous_force_update,
    })
}

/// 切换阴影命令环压缩路径，返回修改前的值。
pub fn apply_shadow_compact(world: &mut World, enabled: bool) -> Result<bool, PortError> {
    let mut gpu = res_mut::<ShadowGpu>(world)?;
    let targets = gpu.targets_mut();
    let previous = targets.compact();
    targets.set_compact(enabled);
    Ok(previous)
}

/// 实例世界 AABB（min / max，米）。
pub type WorldAabb = ([f32; 3], [f32; 3]);

/// 读回全部帧槽的阴影 UBO、标记环与压缩计数，并与调用方提供的 `(slot, world_aabb)` 清单
/// 逐级联做 CPU 可见性对照。
pub fn read_shadow_stats(
    world: &mut World,
    boxes: &[(u32, WorldAabb)],
) -> Result<ShadowStatsSnapshot, PortError> {
    let (enabled, force_update) = {
        let s = res::<ShadowSettings>(world)?;
        (s.enabled, s.force_update)
    };
    let timings_ms = world
        .get_resource::<PerfLedger>()
        .and_then(|p| p.latest())
        .map(|s| ShadowGpuTimings {
            depth_total_ms: s.gpu_shadow_ms,
            build_ms: s.gpu_shadow_build_ms,
            c0_ms: s.gpu_shadow_c0_ms,
            c1_ms: s.gpu_shadow_c1_ms,
            c2_ms: s.gpu_shadow_c2_ms,
            c3_ms: s.gpu_shadow_c3_ms,
            eval_ms: s.gpu_shadow_eval_ms,
        })
        .unwrap_or_default();
    let bound = res::<InstanceTable>(world)?.used_object_slots();
    let mut slots = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT);

    for frame_slot in 0..MAX_FRAMES_IN_FLIGHT {
        let (ubo_bytes, gpu_marks, count_bytes, compact) = {
            let mut gpu = res_mut::<ShadowGpu>(world)?;
            let compact = gpu.targets().compact();
            let targets = gpu.targets_mut();
            let ubo_bytes = read_buffer(
                targets.ubo(frame_slot),
                SHADOW_UBO_SIZE as usize,
                "shadow UBO 读失败",
            )?;
            let gpu_marks = read_buffer(
                targets.mark_mut(frame_slot),
                OBJECT_TABLE_CAPACITY as usize * 16,
                "shadow 标记环读失败",
            )?;
            let count_bytes = read_buffer(
                targets.counts_readback_mut(frame_slot),
                SHADOW_COUNTS_SIZE as usize,
                "shadow 压缩计数镜像读失败",
            )?;
            (ubo_bytes, gpu_marks, count_bytes, compact)
        };

        let mut planes_per_cascade = [[Vec4::ZERO; 6]; SHADOW_CASCADES];
        for (c, cascade) in planes_per_cascade.iter_mut().enumerate() {
            for (p, plane) in cascade.iter_mut().enumerate() {
                let base = UBO_PLANES + (c * 6 + p) * 16;
                *plane = Vec4::new(
                    f32_at(&ubo_bytes, base)?,
                    f32_at(&ubo_bytes, base + 4)?,
                    f32_at(&ubo_bytes, base + 8)?,
                    f32_at(&ubo_bytes, base + 12)?,
                );
            }
        }

        let mut compact_counts = [0u32; 8];
        for (k, v) in compact_counts.iter_mut().enumerate() {
            *v = u32_at(&count_bytes, k * 4)?;
        }

        let mut mismatches = [0u32; SHADOW_CASCADES];
        let mut gpu_visible = [0u32; SHADOW_CASCADES];
        let mut cpu_visible = [0u32; SHADOW_CASCADES];
        for (slot, (wmin, wmax)) in boxes {
            for c in 0..SHADOW_CASCADES {
                let gpu_vis = u32_at(&gpu_marks, *slot as usize * 16 + c * 4)? == 1;
                let cpu_vis =
                    aabb_in_frustum(&planes_per_cascade[c], (*wmin).into(), (*wmax).into());
                gpu_visible[c] += u32::from(gpu_vis);
                cpu_visible[c] += u32::from(cpu_vis);
                mismatches[c] += u32::from(gpu_vis != cpu_vis);
            }
        }

        let splits = (0..SHADOW_CASCADES)
            .map(|k| f32_at(&ubo_bytes, UBO_SPLITS + k * 4))
            .collect::<Result<Vec<f32>, _>>()?;
        let mat_at = |c: usize, row: usize, col: usize| f32_at(&ubo_bytes, c * 64 + (col * 4 + row) * 4);
        let cascades = (0..SHADOW_CASCADES)
            .map(|c| {
                let view_proj = (0..4)
                    .map(|r| (0..4).map(|k| mat_at(c, r, k)).collect::<Result<Vec<_>, _>>())
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(ShadowCascadeStats {
                    gpu_visible: gpu_visible[c],
                    cpu_visible: cpu_visible[c],
                    mismatches: mismatches[c],
                    view_proj,
                    texel_world: f32_at(&ubo_bytes, UBO_TEXEL_WORLD + c * 4)?,
                    inv_span: f32_at(&ubo_bytes, UBO_INV_SPAN + c * 4)?,
                    planes: planes_per_cascade[c]
                        .iter()
                        .map(|p| p.to_array())
                        .collect(),
                })
            })
            .collect::<Result<Vec<_>, PortError>>()?;

        slots.push(ShadowSlotStats {
            slot: frame_slot,
            splits,
            compact,
            opaque_commands: compact_counts[..SHADOW_CASCADES].to_vec(),
            mask_commands: compact_counts[4..4 + SHADOW_CASCADES].to_vec(),
            cascades,
        });
    }

    Ok(ShadowStatsSnapshot {
        enabled,
        force_update,
        bound,
        timings_ms,
        slots,
    })
}
