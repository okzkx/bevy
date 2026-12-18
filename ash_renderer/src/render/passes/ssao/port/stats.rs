//! SSAO 统计回读与全图导出控制面：带 `slot` 边界守卫与 `written == None` 拦截，杜绝越界 panic 与未写垃圾读回。

use ash::vk;
use bevy::prelude::World;

use crate::render::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use crate::render::core::device::one_shot_readback::readback_image_region;
use crate::render::core::port_error::{port_internal, port_res, PortError};
use crate::render::feature_pass::RenderFeatureHost;
use crate::render::passes::ssao::config::SsaoSettings;
use crate::render::passes::ssao::ssao_feature::SsaoFeature;
use crate::render::stats::perf_ledger::PerfLedger;

/// 抽样步长（纹素）：2D 4×4 均匀抽样（1/16）。
const READBACK_STRIDE: u32 = 4;
/// 「暗部」阈值：`ao` 低于它算接触阴影覆盖像素。
const DARK_AO: f32 = 0.8;

/// `ssao_stats` 控制面返回的纯数据快照。
#[derive(Debug, Clone)]
pub struct SsaoStatsSnapshot {
    pub settings: SsaoSettings,
    pub ssao_ms: Option<f64>,
    pub mean_ao: Option<f64>,
    pub min_ao: Option<f32>,
    pub max_ao: Option<f32>,
    pub dark_ratio: Option<f64>,
    pub dark_ao_threshold: f32,
    pub extent: (u32, u32),
    pub region: (u32, u32, u32, u32),
    pub slot: usize,
    pub written: Option<usize>,
    /// 仅在实际走开档统计分支时带出抽样步长（保持 BRP 关档/开档 JSON 字段逐字一致）。
    pub sample_stride: Option<u32>,
}

/// `ssao_dump` 控制面返回的原始小端 f32 图像与元信息。
#[derive(Debug)]
pub struct SsaoDumpData {
    pub bytes: Vec<u8>,
    pub extent: (u32, u32),
    pub slot: usize,
    pub written: Option<usize>,
}

/// 校验并解析帧槽号：越界 `slot` 返回 `PortError::InvalidParams`，绝不越界 panic。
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

/// 导出前守卫：若从未有有效 SSAO 帧提交（`written == None`），拒绝回读未初始化显存。
fn ensure_dump_ready(written: Option<usize>) -> Result<(), PortError> {
    if written.is_none() {
        return Err(PortError::internal(
            "SSAO 尚未完成任何有效帧写入，暂不可导出（请等待首帧开启渲染后重试）",
        ));
    }
    Ok(())
}

/// 读取 SSAO 参数、`ssao_ms` 与全分辨率 AO 图抽样统计；关档、尺寸为零或尚未写入时不触发 GPU 回读。
///
/// # Errors
/// `slot` 越界、资源缺席或回读失败。
pub fn read_ssao_stats(
    world: &World,
    slot: Option<u32>,
    rect: Option<[u32; 4]>,
) -> Result<SsaoStatsSnapshot, PortError> {
    let settings = *port_res::<SsaoSettings>(world)?;
    let targets = port_res::<RenderFeatureHost>(world)?
        .feature::<SsaoFeature>()
        .ok_or_else(|| PortError::internal("RenderFeatureHost 中缺少 SsaoFeature"))?
        .targets();
    let extent = targets.full_extent();
    let written = targets.written_slot();
    let slot = resolve_slot(slot, written)?;
    let ssao_ms = port_res::<PerfLedger>(world)?
        .percentile(0.5, |s| s.gpu_ssao_ms)
        .map(f64::from);
    let (rx, ry, rw, rh) = stats_region(rect, extent);

    // 关档、尺寸为零或尚未有任何有效写入时不触发回读，杜绝读回未初始化垃圾
    if !settings.enabled || extent.width == 0 || extent.height == 0 || written.is_none() {
        return Ok(SsaoStatsSnapshot {
            settings,
            ssao_ms,
            mean_ao: None,
            min_ao: None,
            max_ao: None,
            dark_ratio: None,
            dark_ao_threshold: DARK_AO,
            extent: (extent.width, extent.height),
            region: (rx, ry, rw, rh),
            slot,
            written,
            sample_stride: None,
        });
    }

    let bytes = if rw == 0 || rh == 0 {
        Vec::new()
    } else {
        let ctx = port_res::<Context>(world)?;
        let image = targets
            .full_image_checked(slot)
            .ok_or_else(|| PortError::internal(format!("SSAO 帧槽 {slot} AO 图尚未建立")))?;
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
            4,
        )
        .map_err(port_internal("SSAO 全分辨率 AO 回读失败"))?
    };

    let (sum, dark, count, min_ao, max_ao) = ao_histogram(&bytes, rw);
    let (mean_ao, dark_ratio, min_ao, max_ao) = if count == 0 {
        (None, None, None, None)
    } else {
        (
            Some(sum / count as f64),
            Some(dark as f64 / count as f64),
            Some(min_ao),
            Some(max_ao),
        )
    };

    Ok(SsaoStatsSnapshot {
        settings,
        ssao_ms,
        mean_ao,
        min_ao,
        max_ao,
        dark_ratio,
        dark_ao_threshold: DARK_AO,
        extent: (extent.width, extent.height),
        region: (rx, ry, rw, rh),
        slot,
        written,
        sample_stride: Some(READBACK_STRIDE),
    })
}

/// 回读全分辨率 AO 图原始小端 `f32` 字节流（供 `ssao_dump` 写盘取证）。
///
/// # Errors
/// `slot` 越界、目标未建、尚无有效写入（`written == None`）或回读失败。
pub fn read_ssao_dump(world: &World, slot: Option<u32>) -> Result<SsaoDumpData, PortError> {
    let targets = port_res::<RenderFeatureHost>(world)?
        .feature::<SsaoFeature>()
        .ok_or_else(|| PortError::internal("RenderFeatureHost 中缺少 SsaoFeature"))?
        .targets();
    let extent = targets.full_extent();
    if extent.width == 0 || extent.height == 0 {
        return Err(port_internal("SSAO 目标尚未建立")("extent 为 0"));
    }
    let written = targets.written_slot();
    let slot = resolve_slot(slot, written)?;
    ensure_dump_ready(written)?;
    let image = targets
        .full_image_checked(slot)
        .ok_or_else(|| PortError::internal(format!("SSAO 帧槽 {slot} AO 图尚未建立")))?;
    let ctx = port_res::<Context>(world)?;
    let bytes = readback_image_region(
        ctx,
        image,
        vk::ImageAspectFlags::COLOR,
        vk::ImageLayout::GENERAL,
        vk::Offset2D { x: 0, y: 0 },
        extent,
        4,
    )
    .map_err(port_internal("SSAO 全分辨率 AO 回读失败"))?;
    Ok(SsaoDumpData {
        bytes,
        extent: (extent.width, extent.height),
        slot,
        written,
    })
}

/// 解析并裁剪 `ssao_stats` 的统计矩形：缺省整帧，越界部分裁到画面内。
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

/// 按 [`READBACK_STRIDE`] 2D 4×4 抽行/抽纹素统计 AO：返回（和、暗部数、样本数、最小、最大）。
fn ao_histogram(bytes: &[u8], width: u32) -> (f64, u64, u64, f32, f32) {
    let stride = READBACK_STRIDE as usize;
    let width = width as usize;
    let mut sum = 0.0f64;
    let mut dark = 0u64;
    let mut count = 0u64;
    let mut min_ao = f32::INFINITY;
    let mut max_ao = f32::NEG_INFINITY;
    if width == 0 {
        return (0.0, 0, 0, 0.0, 0.0);
    }
    for (index, texel) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let x = index % width;
        let y = index / width;
        if !x.is_multiple_of(stride) || !y.is_multiple_of(stride) {
            continue;
        }
        let ao = f32::from_le_bytes([texel[0], texel[1], texel[2], texel[3]]);
        if !ao.is_finite() {
            continue;
        }
        sum += f64::from(ao);
        min_ao = min_ao.min(ao);
        max_ao = max_ao.max(ao);
        if ao < DARK_AO {
            dark += 1;
        }
        count += 1;
    }
    (sum, dark, count, min_ao, max_ao)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_slot_and_dump_guard_reject_invalid_states() {
        assert_eq!(resolve_slot(None, None).unwrap(), 0);
        assert_eq!(resolve_slot(None, Some(1)).unwrap(), 1);
        assert_eq!(resolve_slot(Some(0), None).unwrap(), 0);
        assert!(matches!(
            resolve_slot(Some(MAX_FRAMES_IN_FLIGHT as u32), Some(0)),
            Err(PortError::InvalidParams(_))
        ));
        assert!(matches!(
            ensure_dump_ready(None),
            Err(PortError::Internal(_))
        ));
        assert!(ensure_dump_ready(Some(0)).is_ok());
    }

    #[test]
    fn histogram_samples_every_fourth_texel_and_row() {
        let mut bytes = Vec::new();
        for y in 0..4 {
            for x in 0..4 {
                let v = if (x == 0 && y == 0) || (x == 2 && y == 2) {
                    0.5f32
                } else {
                    1.0f32
                };
                bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
        let (sum, dark, count, min_ao, max_ao) = ao_histogram(&bytes, 4);
        assert_eq!(count, 1);
        assert_eq!(dark, 1);
        assert!((sum - 0.5).abs() < 1e-6);
        assert!((min_ao - 0.5).abs() < 1e-6);
        assert!((max_ao - 0.5).abs() < 1e-6);
    }

    #[test]
    fn histogram_skips_non_finite_values() {
        let mut bytes = Vec::new();
        for y in 0..8 {
            let v = if y == 0 {
                f32::NAN
            } else if y == 4 {
                0.25f32
            } else {
                1.0f32
            };
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let (sum, dark, count, min_ao, max_ao) = ao_histogram(&bytes, 1);
        assert_eq!(count, 1);
        assert_eq!(dark, 1);
        assert!((sum - 0.25).abs() < 1e-6);
        assert!((min_ao - 0.25).abs() < 1e-6);
        assert!((max_ao - 0.25).abs() < 1e-6);
    }

    #[test]
    fn empty_width_returns_empty_histogram() {
        let (sum, dark, count, min_ao, max_ao) = ao_histogram(&[], 0);
        assert_eq!(count, 0);
        assert_eq!(dark, 0);
        assert!(sum.abs() < 1e-12);
        assert!(min_ao.abs() < 1e-12);
        assert!(max_ao.abs() < 1e-12);
    }

    #[test]
    fn stats_region_clamps_to_extent() {
        let extent = vk::Extent2D {
            width: 100,
            height: 50,
        };
        assert_eq!(stats_region(None, extent), (0, 0, 100, 50));
        assert_eq!(stats_region(Some([10, 5, 20, 10]), extent), (10, 5, 20, 10));
        assert_eq!(
            stats_region(Some([90, 45, 20, 10]), extent),
            (90, 45, 10, 5)
        );
        assert_eq!(
            stats_region(Some([200, 100, 10, 10]), extent),
            (100, 50, 0, 0)
        );
    }
}
