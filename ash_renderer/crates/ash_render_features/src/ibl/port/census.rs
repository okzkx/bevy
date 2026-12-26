//! 环境光照全量取证端口：`read_ibl_census`（强类型结构，含首帧前 `initialized` 守卫）。

use bevy::prelude::*;

use ash_render_core::core::device::context::Context;
use ash_render_core::core::device::one_shot_readback::readback_buffer;
use ash_render_core::core::frame_pool::FramePool;
use ash_render_core::core::math::octahedral::bucket_to_direction;
use ash_render_core::core::port_error::{port_internal as internal_err, PortError};
use ash_render_core::feature_pass::RenderFeatureHost;
use crate::ibl::ibl_feature::IblFeature;
use crate::ibl::resources::{
    IBL_CUBE_MIPS, IBL_PROBE_BUCKETS, IBL_PROBE_BUFFER_SIZE, IBL_PROBE_RESOLUTION,
};

/// `ash_renderer/ibl_census` 参数：`mip` 可选（缺省 0 = 锐利源；1..8 = 预滤波级）；
/// `probe: true` 读回 GlobalProbe 16 桶；`lut: true` 读回 DFG LUT。
#[derive(Clone, Copy, Debug, Default, serde::Deserialize)]
pub struct IblCensusParams {
    #[serde(default)]
    pub mip: Option<u32>,
    /// true = 读回 GlobalProbe 16 桶（16×4 vec4 = 256 个 float，全量取证）。
    #[serde(default)]
    pub probe: bool,
    /// true = 读回 DFG LUT 而不是 cubemap。
    #[serde(default)]
    pub lut: bool,
    /// 与 `lut: true` 搭配：回该行（y = perceptualRoughness，0..width-1）的 A/B。
    #[serde(default)]
    pub row: Option<u32>,
}

/// DFG LUT 非有限像素诊断条目。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IblDfgBadPixel {
    pub xy: [u32; 2],
    pub bits: [u32; 2],
}

/// cubemap 单面统计。
#[derive(Clone, Debug, PartialEq)]
pub struct IblCubeFaceStats {
    pub face: usize,
    pub min: Option<f32>,
    pub max: Option<f32>,
    pub mean: f64,
    pub non_finite: u64,
    pub center_rgb: Option<Vec<f32>>,
}

/// `ash_renderer/ibl_census` 强类型快照。
#[derive(Clone, Debug)]
pub enum IblCensusSnapshot {
    /// GlobalProbe 16 桶全量 256 个 float 与桶中心方向。
    Probe {
        buckets: u32,
        resolution: u32,
        values: Vec<f32>,
        centers: Vec<[f32; 3]>,
    },
    /// DFG LUT 单行 A/B 曲线。
    LutRow {
        row: usize,
        a: Vec<f32>,
        b: Vec<f32>,
    },
    /// DFG LUT 全局极值与非有限值诊断。
    LutSummary {
        min: Option<f32>,
        max: Option<f32>,
        non_finite: u64,
        bad_pixels: Vec<IblDfgBadPixel>,
    },
    /// 环境 cubemap 指定 mip 的六面统计。
    Cube {
        mip: u32,
        size: usize,
        faces: Vec<IblCubeFaceStats>,
    },
}

/// 守卫 IBL 图像是否已完成首帧布局初始化，防止在首帧提交前对 `UNDEFINED` 布局转 `TRANSFER_SRC`。
fn ensure_census_ready(initialized: bool) -> Result<(), PortError> {
    if !initialized {
        return Err(PortError::internal(
            "IBL 尚未完成首帧布局初始化，暂不可读回（请等待首帧提交后重试）",
        ));
    }
    Ok(())
}

/// 守卫 DFG LUT 是否已完成首次烘焙，防止开启前读回未写入数据。
fn ensure_dfg_ready(dfg_baked: bool) -> Result<(), PortError> {
    if !dfg_baked {
        return Err(PortError::internal(
            "IBL DFG LUT 尚未完成烘焙，暂不可读回（请开启 IBL 并等待首帧烘焙后重试）",
        ));
    }
    Ok(())
}

/// 守卫环境 cubemap 与 GlobalProbe 是否已完成至少一次捕获。
fn ensure_capture_ready(capture_count: u64) -> Result<(), PortError> {
    if capture_count == 0 {
        return Err(PortError::internal(
            "IBL 尚未完成环境捕获，暂不可读回 cubemap 或 GlobalProbe（请开启 IBL 后重试）",
        ));
    }
    Ok(())
}

/// `ash_renderer/ibl_census`：读回环境 cubemap 某一级的六个面，报 min/max/mean、
/// 非有限值计数与中心像素（面方向与接缝的取证口）；`probe: true` 改回 GlobalProbe
/// 16 桶的 256 个 float（16×4 vec4，映射/能量取证）；`lut: true` 改读 DFG LUT 的
/// min/max/非有限计数，`lut + row` 回该行 A/B 曲线。只进验证，不进绘制路径。
///
/// # Errors
/// mip 越界 / 资源缺席 / 首帧尚未初始化 / 读回失败。
pub fn read_ibl_census(
    p: IblCensusParams,
    world: &mut World,
) -> Result<IblCensusSnapshot, PortError> {
    let mip = p.mip.unwrap_or(0);
    if mip >= IBL_CUBE_MIPS {
        return Err(PortError::invalid_params(format!(
            "mip {mip} 越界（环境 cubemap {IBL_CUBE_MIPS} 级）"
        )));
    }
    let (Some(ctx), Some(gpu)) = (
        world.get_resource::<Context>(),
        world
            .get_resource::<RenderFeatureHost>()
            .and_then(|host| host.feature::<IblFeature>())
            .map(IblFeature::gpu),
    ) else {
        return Err(PortError::invalid_params("Vulkan 资源缺席——IBL 未初始化"));
    };
    ensure_census_ready(gpu.is_initialized())?;
    if p.lut {
        ensure_dfg_ready(gpu.is_dfg_baked())?;
    } else {
        ensure_capture_ready(gpu.capture_count())?;
    }
    if let Some(pool) = world.get_resource::<FramePool>() {
        pool.wait_all_inflight()
            .map_err(internal_err("等待在飞帧完成失败"))?;
    }

    if p.probe {
        let mut bytes = vec![0u8; IBL_PROBE_BUFFER_SIZE as usize];
        readback_buffer(ctx, gpu.probe_buffer(), &mut bytes)
            .map_err(internal_err("GlobalProbe 读回失败"))?;
        let values: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect();
        let centers: Vec<[f32; 3]> = (0..IBL_PROBE_BUCKETS)
            .map(|index| bucket_to_direction(index, IBL_PROBE_RESOLUTION))
            .collect();
        return Ok(IblCensusSnapshot::Probe {
            buckets: IBL_PROBE_BUCKETS,
            resolution: IBL_PROBE_RESOLUTION,
            values,
            centers,
        });
    }

    if p.lut {
        let rgba = gpu
            .readback_dfg(ctx)
            .map_err(internal_err("DFG LUT 读回失败"))?;
        if let Some(row) = p.row {
            let width = (rgba.len() / 4).isqrt();
            let row = (row as usize).min(width.saturating_sub(1));
            let base = row * width * 4;
            let mut a = Vec::with_capacity(width);
            let mut b = Vec::with_capacity(width);
            for texel in rgba[base..base + width * 4].as_chunks::<4>().0 {
                a.push(texel[0]);
                b.push(texel[1]);
            }
            return Ok(IblCensusSnapshot::LutRow { row, a, b });
        }
        return Ok(summarize_dfg_lut(&rgba));
    }

    let faces = gpu
        .readback_cube(ctx, mip)
        .map_err(internal_err("环境 cubemap 读回失败"))?;
    let size = faces.first().map_or(0, |rgba| (rgba.len() / 4).isqrt());
    let rows = faces
        .iter()
        .enumerate()
        .map(|(face, rgba)| summarize_cube_face(face, size, rgba))
        .collect();
    Ok(IblCensusSnapshot::Cube {
        mip,
        size,
        faces: rows,
    })
}

/// 统计 DFG LUT（RGBA f32 行主序）的 A/B 极值与非有限值，按实际纹理边长定位坐标。
fn summarize_dfg_lut(rgba: &[f32]) -> IblCensusSnapshot {
    let width = (rgba.len() / 4).isqrt().max(1) as u32;
    let mut min = f32::INFINITY;
    let mut max = f32::NEG_INFINITY;
    let mut non_finite = 0u64;
    let mut bad_pixels = Vec::new();
    for (index, texel) in rgba.as_chunks::<4>().0.iter().enumerate() {
        let mut bad = false;
        for &c in &texel[..2] {
            if !c.is_finite() {
                bad = true;
            } else {
                min = min.min(c);
                max = max.max(c);
            }
        }
        if bad {
            non_finite += 1;
            if bad_pixels.len() < 8 {
                bad_pixels.push(IblDfgBadPixel {
                    xy: [index as u32 % width, index as u32 / width],
                    bits: [texel[0].to_bits() >> 16, texel[1].to_bits() >> 16],
                });
            }
        }
    }
    IblCensusSnapshot::LutSummary {
        min: min.is_finite().then_some(min),
        max: max.is_finite().then_some(max),
        non_finite,
        bad_pixels,
    }
}

/// 统计 cubemap 单面 RGB 极值、均值与非有限值计数（均值分母只计有限样本，不被 NaN/Inf 拉低）。
fn summarize_cube_face(face: usize, size: usize, rgba: &[f32]) -> IblCubeFaceStats {
    let mut min = f32::INFINITY;
    let mut max = f32::NEG_INFINITY;
    let mut sum = 0.0f64;
    let mut finite_count = 0usize;
    let mut non_finite = 0u64;
    for texel in rgba.as_chunks::<4>().0 {
        for &c in &texel[..3] {
            if !c.is_finite() {
                non_finite += 1;
                continue;
            }
            min = min.min(c);
            max = max.max(c);
            sum += f64::from(c);
            finite_count += 1;
        }
    }
    let center_rgb = if size > 0 {
        let offset = ((size / 2) * size + size / 2) * 4;
        rgba.get(offset..offset + 3).map(<[f32]>::to_vec)
    } else {
        None
    };
    let mean = if finite_count > 0 {
        sum / finite_count as f64
    } else {
        0.0
    };
    IblCubeFaceStats {
        face,
        min: min.is_finite().then_some(min),
        max: max.is_finite().then_some(max),
        mean,
        non_finite,
        center_rgb,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_face_mean_excludes_non_finite_samples() {
        // 2×2=4 像素，共 12 个 RGB 通道：其中 3 个非有限（NaN/Inf/-Inf），其余 9 个全为 2.0
        let rgba = [
            2.0,
            f32::NAN,
            2.0,
            1.0,
            f32::INFINITY,
            2.0,
            2.0,
            1.0,
            2.0,
            2.0,
            f32::NEG_INFINITY,
            1.0,
            2.0,
            2.0,
            2.0,
            1.0,
        ];
        let stats = summarize_cube_face(0, 2, &rgba);
        assert_eq!(stats.non_finite, 3);
        assert_eq!(stats.min, Some(2.0));
        assert_eq!(stats.max, Some(2.0));
        assert!((stats.mean - 2.0).abs() < 1e-12);
    }

    #[test]
    fn dfg_summary_uses_actual_texture_width_for_bad_pixel_coords() {
        // 4×4 LUT，在 (2, 3)（index = 14）放一个 NaN，验证不硬编码 128
        let mut rgba = vec![0.5f32; 4 * 4 * 4];
        rgba[14 * 4] = f32::NAN;
        let IblCensusSnapshot::LutSummary {
            non_finite,
            bad_pixels,
            min,
            max,
        } = summarize_dfg_lut(&rgba)
        else {
            panic!("预期 LutSummary");
        };
        assert_eq!(non_finite, 1);
        assert_eq!(min, Some(0.5));
        assert_eq!(max, Some(0.5));
        assert_eq!(bad_pixels.len(), 1);
        assert_eq!(bad_pixels[0].xy, [2, 3]);
    }

    #[test]
    fn census_guard_rejects_uninitialized_ibl() {
        assert!(matches!(
            ensure_census_ready(false),
            Err(PortError::Internal(_))
        ));
        assert!(ensure_census_ready(true).is_ok());
        assert!(matches!(
            ensure_dfg_ready(false),
            Err(PortError::Internal(_))
        ));
        assert!(ensure_dfg_ready(true).is_ok());
        assert!(matches!(
            ensure_capture_ready(0),
            Err(PortError::Internal(_))
        ));
        assert!(ensure_capture_ready(1).is_ok());

        // 无 Vulkan 上下文时同样安全返回错而非 panic
        let mut world = World::new();
        assert!(read_ibl_census(IblCensusParams::default(), &mut world).is_err());
    }
}
