//! 屏幕空间反射统计回读控制面：`read_ssr_stats`（`slot` 边界守卫 + 2D 4×4 有限值统计）。

use ash::vk;
use bevy::prelude::*;
use serde::Deserialize;

use crate::common::bytes::half_to_f32;
use crate::render::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use crate::render::core::device::one_shot_readback::readback_image_region;
use crate::render::core::port_error::{port_internal as internal_err, port_res as res, PortError};
use crate::render::feature_pass::RenderFeatureHost;
use crate::render::passes::reflection::config::ReflectionSettings;
use crate::render::passes::reflection::reflection_feature::ReflectionFeature;
use crate::render::stats::perf_ledger::PerfLedger;

/// 抽样步长（纹素）：2D 网格每 4 行 × 每 4 列取 1 点（1/16 抽样）。
const READBACK_STRIDE: u32 = 4;
/// 反射图每纹素字节数（`R16G16B16A16_SFLOAT` = 4 × f16）。
const REFLECTION_TEXEL_BYTES: usize = 8;
/// 判「命中」的权重阈值（抵抗 16F 舍入）。
const HIT_W: f32 = 1e-4;

/// `ssr_stats` 的可省字段。
#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct SsrStatsParams {
    /// 帧槽；缺省用最近一次写完的槽（没写过则 0）。
    pub slot: Option<u32>,
    /// 只统计反射图上的矩形 `[x, y, w, h]`（像素），越界部分裁到图内。
    pub rect: Option<[u32; 4]>,
}

/// `ash_renderer/ssr_stats` 强类型快照（零 `serde_json`）。
#[derive(Clone, Copy, Debug)]
pub struct SsrStatsSnapshot {
    pub settings: ReflectionSettings,
    pub ssr_ms: Option<f64>,
    pub hit_ratio: Option<f64>,
    pub mean_w: Option<f64>,
    pub hit_threshold: f32,
    pub extent: (u32, u32),
    pub full_extent: (u32, u32),
    pub region: (u32, u32, u32, u32),
    pub slot: usize,
    pub written: Option<usize>,
    /// 仅实际发生回读统计时带出 `Some(READBACK_STRIDE)`（保持既有 JSON 契约）。
    pub sample_stride: Option<u32>,
}

/// 校验并解析帧槽号：显式传入越界槽位返回 `PortError::InvalidParams`，绝不索引越界 panic。
fn resolve_slot(requested: Option<u32>, written: Option<usize>) -> Result<usize, PortError> {
    match requested {
        Some(s) => {
            let slot = s as usize;
            if slot >= MAX_FRAMES_IN_FLIGHT {
                return Err(PortError::invalid_params(format!(
                    "slot {s} 越界（有效范围 0..{MAX_FRAMES_IN_FLIGHT}）"
                )));
            }
            Ok(slot)
        }
        None => Ok(written.unwrap_or(0)),
    }
}

/// `ash_renderer/ssr_stats`：SSR 参数、`ssr_ms` 与反射图 1/16 二维抽样统计。
///
/// 关档、目标未建或尚未完成任何有效帧写入（`written == None`）时不触发回读。
///
/// # Errors
/// `slot` 越界、资源缺席或反射图读回失败。
pub fn read_ssr_stats(p: SsrStatsParams, world: &World) -> Result<SsrStatsSnapshot, PortError> {
    let settings = *res::<ReflectionSettings>(world)?;
    let targets = res::<RenderFeatureHost>(world)?
        .feature::<ReflectionFeature>()
        .ok_or_else(|| PortError::internal("RenderFeatureHost 中缺少 ReflectionFeature"))?
        .targets();
    let extent = targets.half_extent();
    let full_extent = targets.full_extent();
    let written = targets.ledger().written_slot();
    let slot = resolve_slot(p.slot, written)?;
    let ssr_ms = res::<PerfLedger>(world)?
        .percentile(0.5, |s| s.gpu_ssr_ms)
        .map(f64::from);
    let (rx, ry, rw, rh) = stats_region(p.rect, extent);

    // 关档、尺寸为零或尚未完成首帧写入时不触发 GPU 回读，避免读回未初始化显存
    if !settings.enabled || extent.width == 0 || extent.height == 0 || written.is_none() {
        return Ok(SsrStatsSnapshot {
            settings,
            ssr_ms,
            hit_ratio: None,
            mean_w: None,
            hit_threshold: HIT_W,
            extent: (extent.width, extent.height),
            full_extent: (full_extent.width, full_extent.height),
            region: (rx, ry, rw, rh),
            slot,
            written,
            sample_stride: None,
        });
    }

    let bytes = if rw == 0 || rh == 0 {
        Vec::new()
    } else {
        let ctx = res::<Context>(world)?;
        let image = targets
            .image_checked(slot)
            .ok_or_else(|| PortError::internal(format!("SSR 帧槽 {slot} 反射图尚未建立")))?;
        readback_image_region(
            ctx,
            image,
            vk::ImageAspectFlags::COLOR,
            vk::ImageLayout::GENERAL,
            vk::Offset2D {
                x: rx as i32,
                y: ry as i32,
            },
            vk::Extent2D {
                width: rw,
                height: rh,
            },
            REFLECTION_TEXEL_BYTES as u64,
        )
        .map_err(internal_err("SSR 反射图回读失败"))?
    };

    let (hits, count, mean_w) = reflection_histogram(&bytes, rw);
    let hit_ratio = (count > 0).then(|| f64::from(hits) / f64::from(count));

    Ok(SsrStatsSnapshot {
        settings,
        ssr_ms,
        hit_ratio,
        mean_w,
        hit_threshold: HIT_W,
        extent: (extent.width, extent.height),
        full_extent: (full_extent.width, full_extent.height),
        region: (rx, ry, rw, rh),
        slot,
        written,
        sample_stride: Some(READBACK_STRIDE),
    })
}

/// 解析并裁剪 `ssr_stats` 的统计矩形：缺省整帧，越界部分裁到图内。
fn stats_region(rect: Option<[u32; 4]>, extent: vk::Extent2D) -> (u32, u32, u32, u32) {
    let (x, y, w, h) = match rect {
        Some([x, y, w, h]) => (x, y, w, h),
        None => (0, 0, extent.width, extent.height),
    };
    let x = x.min(extent.width);
    let y = y.min(extent.height);
    let w = w.min(extent.width - x);
    let h = h.min(extent.height - y);
    (x, y, w, h)
}

/// 2D 4×4 均匀抽样扫描反射图：数有限命中纹素（`w > HIT_W`）、有限样本数与 `w` 均值。
fn reflection_histogram(bytes: &[u8], width: u32) -> (u32, u32, Option<f64>) {
    let stride = READBACK_STRIDE as usize;
    let width = width as usize;
    if width == 0 {
        return (0, 0, None);
    }
    let mut hits = 0u32;
    let mut count = 0u32;
    let mut sum = 0.0f64;
    for (index, texel) in bytes
        .as_chunks::<REFLECTION_TEXEL_BYTES>()
        .0
        .iter()
        .enumerate()
    {
        let x = index % width;
        let y = index / width;
        if !x.is_multiple_of(stride) || !y.is_multiple_of(stride) {
            continue;
        }
        let alpha = u16::from_le_bytes([texel[6], texel[7]]);
        let w = half_to_f32(alpha);
        if !w.is_finite() {
            continue;
        }
        if w > HIT_W {
            hits += 1;
        }
        sum += f64::from(w);
        count += 1;
    }
    let mean_w = (count > 0).then(|| sum / f64::from(count));
    (hits, count, mean_w)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack_rgba16_alpha(alpha_bits: u16) -> [u8; 8] {
        let mut out = [0u8; 8];
        out[6..8].copy_from_slice(&alpha_bits.to_le_bytes());
        out
    }

    #[test]
    fn resolve_slot_rejects_out_of_range_without_panic() {
        assert_eq!(resolve_slot(None, None).unwrap(), 0);
        assert_eq!(resolve_slot(None, Some(1)).unwrap(), 1);
        assert_eq!(resolve_slot(Some(0), Some(1)).unwrap(), 0);
        assert!(matches!(
            resolve_slot(Some(MAX_FRAMES_IN_FLIGHT as u32), Some(0)),
            Err(PortError::InvalidParams(_))
        ));
        assert!(matches!(
            resolve_slot(Some(99), None),
            Err(PortError::InvalidParams(_))
        ));
    }

    #[test]
    fn reflection_histogram_uses_2d_stride_and_skips_non_finite() {
        // 8×8 图，2D 4×4 采样点为 (0,0), (4,0), (0,4), (4,4) 共 4 点：
        // (0,0) = 1.0 (0x3c00), (4,0) = 0.5 (0x3800), (0,4) = NaN (0x7e00), (4,4) = 0.0 (0x0000)
        // 其余非采样点全置 Inf 确认不被误采样
        let mut bytes = Vec::with_capacity(8 * 8 * 8);
        for y in 0..8usize {
            for x in 0..8usize {
                let bits = match (x, y) {
                    (0, 0) => 0x3c00,
                    (4, 0) => 0x3800,
                    (0, 4) => 0x7e00,
                    (4, 4) => 0x0000,
                    _ => 0x7c00, // +Inf
                };
                bytes.extend_from_slice(&pack_rgba16_alpha(bits));
            }
        }
        let (hits, count, mean_w) = reflection_histogram(&bytes, 8);
        assert_eq!(count, 3);
        assert_eq!(hits, 2);
        assert!((mean_w.unwrap() - 0.5).abs() < 1e-6);
    }
}
