//! LOD 选档对照、参数校验与缺口位图解码控制面。

use bevy::math::Mat4;
use bevy::prelude::World;

use crate::render::core::device::context::Context;
use crate::render::core::device::swapchain::Swapchain;
use crate::render::core::port_error::{port_internal, port_res, port_res_mut, PortError};
use crate::render::resident::tables::instance_table::{InstanceTable, MAX_LOD_LEVELS};

use super::super::config::{
    aabb_screen_rect, lod_hysteresis_level, lod_raw_level, validate_lod_params, LodDiagnostics,
    LodSettings,
};
use super::hiz_port::clamp_rect_to_screen;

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
///
/// # Errors
/// 资源缺席、回读失败或槽位越界。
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
///
/// # Errors
/// 参数越界或 `LodSettings` 资源缺席。
pub fn apply_lod_params(
    world: &mut World,
    threshold_px: Option<f32>,
    hysteresis: Option<f32>,
) -> Result<LodSettings, PortError> {
    validate_lod_params(threshold_px, hysteresis)?;
    let mut settings = port_res_mut::<LodSettings>(world)?;
    if let Some(threshold) = threshold_px {
        settings.threshold_px = threshold;
    }
    if let Some(hyst) = hysteresis {
        settings.hysteresis = hyst;
    }
    Ok(*settings)
}

/// 把 GPU 缺口位图字解码为置位的 LOD 档位号列表。
#[must_use]
pub fn decode_lod_gap_bits(bits: u32) -> Vec<u32> {
    (0..MAX_LOD_LEVELS)
        .filter(|level| (bits >> level) & 1 == 1)
        .collect()
}
