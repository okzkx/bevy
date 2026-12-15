//! 可见性链（剔除 / 遮挡 / Hi-Z / LOD / 缺口位图）窄控制面：收拢 GPU 标记环、
//! 档位环与 Hi-Z 金字塔读回、偏移解码和参数校验。`remote/features/{cull,lod,gap}`
//! 只负责收集 `scene` 侧实体参照与 JSON 协议拼装，不接触布局常量、`Context` 或
//! `InstanceTable`/`HizPyramid` 句柄。

use bevy::math::{Mat4, Vec2};
use bevy::prelude::World;

use crate::render::core::device::context::Context;
use crate::render::core::device::swapchain::Swapchain;
use crate::render::core::port_error::{port_internal, port_res, port_res_mut, PortError};
use crate::render::resident::tables::instance_table::{InstanceTable, MAX_LOD_LEVELS};

use super::cull::{CullDiagnostics, CullSettings};
use super::hiz::{occluded_reverse_z, occlusion_mip_level, HizCensus};
use super::lod::{lod_hysteresis_level, lod_raw_level, LodDiagnostics, LodSettings};
use super::occlusion::{
    aabb_screen_rect, OcclusionDiagnostics, OcclusionFallback, OcclusionSettings,
};
use super::visibility_gpu::VisibilityGpu;

/// 投屏矩形钳进 `[0, screen]`，与 `lod_select.wgsl` / `occlusion.wgsl` 同式。
fn clamp_rect_to_screen(px_min: Vec2, px_max: Vec2, screen: [f32; 2]) -> (Vec2, Vec2) {
    let screen = Vec2::from_array(screen);
    (
        px_min.clamp(Vec2::ZERO, screen),
        px_max.clamp(Vec2::ZERO, screen),
    )
}

/// 视锥 + 遮挡标记环 GPU 读回快照（按调用方传入的实例槽号顺序给出 GPU 可见标记）。
pub struct CullMarksSnapshot {
    pub enabled: bool,
    pub bound: u32,
    pub marks_frame: usize,
    pub gpu_visible_per_slot: Vec<bool>,
    pub occlusion_settings_enabled: bool,
    pub occlusion_dispatched: bool,
    pub occlusion_fallback: Option<&'static str>,
    pub occlusion_visible: u32,
    pub occ_marks_frame: usize,
}

/// 读回视锥标记环与遮挡标记环中指定实例槽的可见状态。
pub fn read_cull_and_occlusion_marks(
    world: &mut World,
    slots: &[u32],
) -> Result<CullMarksSnapshot, PortError> {
    let (marks_frame, bound, enabled) = {
        let diag = port_res::<CullDiagnostics>(world)?;
        let settings = port_res::<CullSettings>(world)?;
        (diag.marks_frame, diag.bound, settings.enabled)
    };
    let occ_marks_frame = port_res::<OcclusionDiagnostics>(world)?.marks_frame;
    let max_slot = slots.iter().copied().max().map_or(0, |s| s as usize + 1);
    let read_count = max_slot.max(bound as usize);
    let (gpu_marks, occ_marks) = {
        let ctx = port_res::<Context>(world)?;
        let tables = port_res::<InstanceTable>(world)?;
        let marks = tables
            .readback_marks(ctx, marks_frame, read_count)
            .map_err(port_internal("标记环回读失败"))?;
        let occ = tables
            .readback_occ_marks(ctx, occ_marks_frame, read_count)
            .map_err(port_internal("遮挡标记环回读失败"))?;
        (marks, occ)
    };
    let mut gpu_visible_per_slot = Vec::with_capacity(slots.len());
    for &slot in slots {
        let vis = gpu_marks
            .get(slot as usize)
            .copied()
            .ok_or_else(|| PortError::Internal(format!("标记环读回越界：槽 {slot}")))?
            == 1;
        gpu_visible_per_slot.push(vis);
    }

    let mut occlusion_visible = 0u32;
    for &slot in slots {
        let occ = occ_marks
            .get(slot as usize)
            .copied()
            .ok_or_else(|| PortError::Internal(format!("遮挡标记环读回越界：槽 {slot}")))?;
        if occ == 1 {
            occlusion_visible += 1;
        }
    }

    let (occlusion_settings_enabled, occlusion_dispatched, occlusion_fallback) = {
        let diag = port_res::<OcclusionDiagnostics>(world)?;
        let settings = port_res::<OcclusionSettings>(world)?;
        (
            settings.enabled,
            diag.dispatched,
            diag.fallback.map(|f| match f {
                OcclusionFallback::Disabled => "disabled",
                OcclusionFallback::CullOff => "cull_off",
                OcclusionFallback::PyramidWarmup => "pyramid_warmup",
                OcclusionFallback::CameraJump => "camera_jump",
            }),
        )
    };

    Ok(CullMarksSnapshot {
        enabled,
        bound,
        marks_frame,
        gpu_visible_per_slot,
        occlusion_settings_enabled,
        occlusion_dispatched,
        occlusion_fallback,
        occlusion_visible,
        occ_marks_frame,
    })
}

/// 读回 Hi-Z 金字塔指定帧槽的逐级（或单级）统计。
pub fn read_hiz_census(
    world: &World,
    slot: usize,
    level: Option<u32>,
) -> Result<Vec<HizCensus>, PortError> {
    let ctx = world
        .get_resource::<Context>()
        .ok_or_else(|| PortError::Internal("Context 缺席——Vulkan 未初始化".into()))?;
    let hiz = world
        .get_resource::<VisibilityGpu>()
        .ok_or_else(|| PortError::Internal("VisibilityGpu 资源缺席".into()))?
        .hiz();
    let levels = hiz.levels();
    if let Some(level) = level.filter(|l| *l >= levels) {
        return Err(PortError::InvalidParams(format!(
            "level {level} 越界（金字塔 {levels} 级）"
        )));
    }
    let wanted: Vec<u32> = level
        .map(|l| vec![l])
        .unwrap_or_else(|| (0..levels).collect());
    let mut rows = Vec::with_capacity(wanted.len());
    for lv in wanted {
        let census = hiz
            .readback_level(ctx, slot, lv)
            .map_err(port_internal("Hi-Z 读回失败"))?;
        rows.push(census);
    }
    Ok(rows)
}

/// 遮挡探针单行几何输入（由调用方从 `InstanceLedger` + `MeshPool` 收集）。
pub struct OcclusionProbeInput {
    pub model: Mat4,
    pub local_aabb: ([f32; 3], [f32; 3]),
}

/// 遮挡探针单行判定结果（与 `occlusion.wgsl` 同语义）。
pub enum OcclusionProbeOutput {
    BehindCamera,
    Probed {
        px_rect: [f32; 4],
        level: u32,
        level_size: [u32; 2],
        taps: [f32; 4],
        occluder: f32,
        obj_depth_max: f32,
        occluded: bool,
    },
}

/// 对一组世界包围盒执行 Hi-Z 遮挡判定 CPU 参照（含 mip 选层与 2×2 tap 读回）。
pub fn probe_occlusion_entries(
    world: &World,
    view_proj: &Mat4,
    slot: usize,
    entries: &[OcclusionProbeInput],
) -> Result<Vec<OcclusionProbeOutput>, PortError> {
    let ctx = world
        .get_resource::<Context>()
        .ok_or_else(|| PortError::Internal("Context 缺席——Vulkan 未初始化".into()))?;
    let hiz = world
        .get_resource::<VisibilityGpu>()
        .ok_or_else(|| PortError::Internal("VisibilityGpu 资源缺席".into()))?
        .hiz();
    let levels = hiz.levels();
    let screen = {
        let (w, h) = hiz.level_dims(0);
        [w as f32, h as f32]
    };

    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some((px_min, px_max, depth_max)) = aabb_screen_rect(
            view_proj,
            &entry.model,
            entry.local_aabb.0,
            entry.local_aabb.1,
            screen,
        ) else {
            out.push(OcclusionProbeOutput::BehindCamera);
            continue;
        };
        let (px_min, px_max) = clamp_rect_to_screen(px_min, px_max, screen);
        let px_w = px_max.x - px_min.x;
        let px_h = px_max.y - px_min.y;
        let level = occlusion_mip_level(px_w, px_h, levels);
        let (lw, lh, data) = hiz
            .readback_level_raw(ctx, slot, level)
            .map_err(port_internal("Hi-Z 读回失败"))?;
        let dims = Vec2::new(lw as f32, lh as f32);
        let scale = dims / Vec2::from_array(screen);
        let clamp_max = (dims - Vec2::splat(1.0)).max(Vec2::ZERO);
        let tile = (px_min * scale).clamp(Vec2::ZERO, clamp_max).as_uvec2();
        let (x1, y1) = (
            (tile.x + 1).min(lw.saturating_sub(1)),
            (tile.y + 1).min(lh.saturating_sub(1)),
        );
        let at = |x: u32, y: u32| -> Result<f32, PortError> {
            data.get((y as usize) * (lw as usize) + (x as usize))
                .copied()
                .ok_or_else(|| {
                    PortError::Internal(format!(
                        "Hi-Z 第 {level} 级读回越界：({x},{y}) 超出 {lw}×{lh}"
                    ))
                })
        };
        let taps = [
            at(tile.x, tile.y)?,
            at(x1, tile.y)?,
            at(tile.x, y1)?,
            at(x1, y1)?,
        ];
        let occluder = taps.iter().copied().fold(f32::INFINITY, f32::min);
        out.push(OcclusionProbeOutput::Probed {
            px_rect: [px_min.x, px_min.y, px_max.x, px_max.y],
            level,
            level_size: [lw, lh],
            taps,
            occluder,
            obj_depth_max: depth_max,
            occluded: occluded_reverse_z(depth_max, occluder),
        });
    }
    Ok(out)
}

/// LOD 对照单行输入（由调用方从 `InstanceLedger` + `MeshPool` 收集）。
pub struct LodCensusInput {
    pub slot: u32,
    pub model: Mat4,
    pub local_aabb: ([f32; 3], [f32; 3]),
}

/// LOD 对照单行 GPU/CPU 结果。
pub struct LodCensusRow {
    pub gpu: u32,
    pub cpu: u32,
    pub raw: u32,
    pub size_px: f32,
}

/// LOD 档位对照快照。
pub struct LodCensusSnapshot {
    pub enabled: bool,
    pub threshold_px: f32,
    pub hysteresis: f32,
    pub bound: u32,
    pub marks_frame: usize,
    pub level_counts: Vec<u32>,
    pub rows: Vec<LodCensusRow>,
}

/// 读回 LOD 档位环并按当前相机与 swapchain 尺寸计算逐实例 GPU/CPU 参照。
pub fn read_lod_census(
    world: &mut World,
    view_proj: &Mat4,
    entries: &[LodCensusInput],
) -> Result<LodCensusSnapshot, PortError> {
    let (marks_frame, bound, enabled, threshold, hysteresis) = {
        let diag = port_res::<LodDiagnostics>(world)?;
        let settings = port_res::<LodSettings>(world)?;
        (
            diag.marks_frame,
            diag.bound,
            settings.enabled,
            settings.threshold_px,
            settings.hysteresis,
        )
    };
    let swapchain_extent = {
        let swapchain = port_res::<Swapchain>(world)?;
        [
            swapchain.extent.width as f32,
            swapchain.extent.height as f32,
        ]
    };

    let mut raw_rows: Vec<(u32, u32, f32)> = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some((px_min, px_max, _)) = aabb_screen_rect(
            view_proj,
            &entry.model,
            entry.local_aabb.0,
            entry.local_aabb.1,
            swapchain_extent,
        ) else {
            raw_rows.push((entry.slot, 0, 0.0));
            continue;
        };
        let (px_min, px_max) = clamp_rect_to_screen(px_min, px_max, swapchain_extent);
        let size = (px_max.x - px_min.x).max(px_max.y - px_min.y);
        let raw = lod_raw_level(size, threshold, MAX_LOD_LEVELS);
        raw_rows.push((entry.slot, raw, size));
    }

    let gpu_levels = {
        let ctx = port_res::<Context>(world)?;
        let tables = port_res::<InstanceTable>(world)?;
        let max_slot = raw_rows
            .iter()
            .map(|(s, _, _)| *s as usize + 1)
            .max()
            .unwrap_or(0);
        tables
            .readback_lod_levels(ctx, marks_frame, max_slot.max(bound as usize))
            .map_err(port_internal("档位环回读失败"))?
    };

    let mut counts = vec![0u32; MAX_LOD_LEVELS as usize];
    let mut rows = Vec::with_capacity(raw_rows.len());
    for (slot, raw, size_px) in raw_rows {
        let gpu = gpu_levels
            .get(slot as usize)
            .copied()
            .ok_or_else(|| PortError::Internal(format!("档位环读回越界：槽 {slot}")))?
            .min(MAX_LOD_LEVELS - 1);
        counts[gpu as usize] += 1;
        let cpu = lod_hysteresis_level(raw, gpu, size_px, threshold, hysteresis, MAX_LOD_LEVELS);
        rows.push(LodCensusRow {
            gpu,
            cpu,
            raw,
            size_px,
        });
    }

    Ok(LodCensusSnapshot {
        enabled,
        threshold_px: threshold,
        hysteresis,
        bound,
        marks_frame,
        level_counts: counts,
        rows,
    })
}

/// 校验并写入 LOD 选档参数（阈值与迟滞）；返回写入后的完整设置。
pub fn apply_lod_params(
    world: &mut World,
    threshold_px: Option<f32>,
    hysteresis: Option<f32>,
) -> Result<LodSettings, PortError> {
    if let Some(threshold) = threshold_px
        && (!threshold.is_finite() || threshold <= 0.0)
    {
        return Err(PortError::InvalidParams(format!(
            "threshold_px {threshold} 非法（须为有限正数）"
        )));
    }
    if let Some(hyst) = hysteresis
        && (!hyst.is_finite() || !(0.0..1.0).contains(&hyst))
    {
        return Err(PortError::InvalidParams(format!(
            "hysteresis {hyst} 非法（须为有限值且 ∈ [0,1)）"
        )));
    }
    let mut settings = port_res_mut::<LodSettings>(world)?;
    if let Some(threshold) = threshold_px {
        settings.threshold_px = threshold;
    }
    if let Some(hyst) = hysteresis {
        settings.hysteresis = hyst;
    }
    Ok(LodSettings {
        enabled: settings.enabled,
        threshold_px: settings.threshold_px,
        hysteresis: settings.hysteresis,
    })
}

/// 把 GPU 缺口位图字解码为置位的 LOD 档位号列表。
#[must_use]
pub fn decode_lod_gap_bits(bits: u32) -> Vec<u32> {
    (0..MAX_LOD_LEVELS)
        .filter(|level| (bits >> level) & 1 == 1)
        .collect()
}
