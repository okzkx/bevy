//! 环境光照诊断摘要端口：`read_ibl_stats`（强类型结构，不含 `serde_json`）。

use bevy::prelude::*;

use ash_render_core::core::device::context::Context;
use ash_render_core::core::device::one_shot_readback::readback_buffer;
use ash_render_core::core::frame_pool::FramePool;
use ash_render_core::core::math::octahedral::{
    bucket_to_direction, direction_to_bucket, eval_probe_bucket,
};
use ash_render_core::core::port_error::{port_internal as internal_err, port_res as res, PortError};
use ash_render_core::feature_pass::RenderFeatureHost;
use crate::ibl::config::IblSettings;
use crate::ibl::ibl_feature::IblFeature;
use crate::ibl::resources::{
    IBL_PROBE_BUCKETS, IBL_PROBE_BUFFER_SIZE, IBL_PROBE_RESOLUTION, IBL_SH_BUFFER_SIZE,
    IBL_STATS_BUFFER_SIZE, IBL_STATS_FLOATS,
};
use ash_render_core::stats::perf_ledger::PerfLedger;

use super::commands::IblSettingsSnapshot;

/// GlobalProbe 单轴方向求值摘要。
#[derive(Clone, Copy, Debug)]
pub struct IblProbeDirectionSample {
    pub name: &'static str,
    pub bucket: u32,
    pub irradiance: [f32; 3],
}

/// GlobalProbe 16 桶摘要。
#[derive(Clone, Debug)]
pub struct IblProbe16Summary {
    pub resolution: u32,
    pub buckets: u32,
    pub directions: [IblProbeDirectionSample; 6],
    pub center_energy: Vec<[f32; 3]>,
}

/// SH-L2 两条自检误差快照。
#[derive(Clone, Debug)]
pub struct IblSelfCheckSnapshot {
    pub valid: bool,
    pub l0_rel_error: Option<f32>,
    pub normal_max_rel_error: f32,
    pub normal_rel_errors: Vec<f32>,
}

/// IBL 捕获账本与耗时快照。
#[derive(Clone, Copy, Debug)]
pub struct IblCaptureSnapshot {
    pub count: u64,
    pub last_hash: u64,
    pub last_capture_gpu_ms: Option<f32>,
    pub window_max_gpu_ms: f32,
}

/// Vulkan 在场时的 IBL GPU 读数快照。
#[derive(Clone, Debug)]
pub struct IblGpuStatsSnapshot {
    pub sh_l2: Vec<[f32; 3]>,
    pub probe16: IblProbe16Summary,
    pub self_check: IblSelfCheckSnapshot,
    pub capture: IblCaptureSnapshot,
    pub gpu_lighting_ms_p50: Option<f32>,
}

/// `ash_renderer/ibl_stats` 强类型快照（禁渲染宿主时 `gpu = None`）。
#[derive(Clone, Debug)]
pub struct IblStatsSnapshot {
    pub settings: IblSettingsSnapshot,
    pub gpu: Option<IblGpuStatsSnapshot>,
}

/// `ash_renderer/ibl_stats`：设置、SH-L2 系数、两条自检误差、捕获账本与 GlobalProbe
/// 六方向摘要。Vulkan 资源缺席（禁渲染宿主）时只回设置（`gpu = None`）。
///
/// # Errors
/// `IblSettings` 缺席或 GPU 缓冲读回失败。
pub fn read_ibl_stats(world: &mut World) -> Result<IblStatsSnapshot, PortError> {
    let settings = IblSettingsSnapshot::from_settings(res::<IblSettings>(world)?);
    let (Some(ctx), Some(gpu)) = (
        world.get_resource::<Context>(),
        world
            .get_resource::<RenderFeatureHost>()
            .and_then(|host| host.feature::<IblFeature>())
            .map(IblFeature::gpu),
    ) else {
        return Ok(IblStatsSnapshot {
            settings,
            gpu: None,
        });
    };
    // 首帧初始化提交前缓冲仍为未清零显存，仅返回设置避免回读垃圾数据。
    if !gpu.is_initialized() {
        return Ok(IblStatsSnapshot {
            settings,
            gpu: None,
        });
    }
    if let Some(pool) = world.get_resource::<FramePool>() {
        pool.wait_all_inflight()
            .map_err(internal_err("等待在飞帧完成失败"))?;
    }

    // SH 系数：9 行 vec4（xyz = RGB，w 未用）
    let mut sh_bytes = vec![0u8; IBL_SH_BUFFER_SIZE as usize];
    readback_buffer(ctx, gpu.sh_buffer(), &mut sh_bytes)
        .map_err(internal_err("SH 缓冲读回失败"))?;
    let sh_l2: Vec<[f32; 3]> = sh_bytes
        .as_chunks::<16>()
        .0
        .iter()
        .map(|row| {
            let mut rgb = [0.0f32; 3];
            for (i, c) in rgb.iter_mut().enumerate() {
                *c = f32::from_le_bytes(row[i * 4..i * 4 + 4].try_into().unwrap_or([0; 4]));
            }
            rgb
        })
        .collect();

    // 自检：`[0]` = l=0 归一化、`[1..15]` = 14 个法线的求值对积分相对误差
    let mut stats_bytes = vec![0u8; IBL_STATS_BUFFER_SIZE as usize];
    readback_buffer(ctx, gpu.stats_buffer(), &mut stats_bytes)
        .map_err(internal_err("IBL 自检读回失败"))?;
    let stats: Vec<f32> = stats_bytes
        .as_chunks::<4>()
        .0
        .iter()
        .take(IBL_STATS_FLOATS)
        .map(|c| f32::from_le_bytes(*c))
        .collect();
    let normal_rel_errors: Vec<f32> = stats.get(1..15).map(<[f32]>::to_vec).unwrap_or_default();
    let normal_max_rel_error = normal_rel_errors.iter().copied().fold(0.0f32, f32::max);

    // GlobalProbe 16 桶：读回 1KB（16×4 vec4 = 256 个 float），按 ±X/±Y/±Z 六方向求值
    let mut probe_bytes = vec![0u8; IBL_PROBE_BUFFER_SIZE as usize];
    readback_buffer(ctx, gpu.probe_buffer(), &mut probe_bytes)
        .map_err(internal_err("GlobalProbe 读回失败"))?;
    let probe_floats: Vec<f32> = probe_bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect();
    let mut buckets = [[[0.0f32; 4]; 4]; IBL_PROBE_BUCKETS as usize];
    for (bucket, row) in buckets.iter_mut().enumerate() {
        for (line, value) in row.iter_mut().enumerate() {
            let base = (bucket * 4 + line) * 4;
            for (channel, slot) in value.iter_mut().enumerate() {
                *slot = probe_floats.get(base + channel).copied().unwrap_or(0.0);
            }
        }
    }
    let axes = [
        ("+x", [1.0f32, 0.0, 0.0]),
        ("-x", [-1.0, 0.0, 0.0]),
        ("+y", [0.0, 1.0, 0.0]),
        ("-y", [0.0, -1.0, 0.0]),
        ("+z", [0.0, 0.0, 1.0]),
        ("-z", [0.0, 0.0, -1.0]),
    ];
    let directions = axes.map(|(name, direction)| {
        let bucket = direction_to_bucket(direction, IBL_PROBE_RESOLUTION);
        let irradiance = eval_probe_bucket(direction, &buckets[bucket as usize]);
        IblProbeDirectionSample {
            name,
            bucket,
            irradiance,
        }
    });
    // 能量自检采样点：每桶在桶中心方向求值（常量天空 ≈ πL）。
    let center_energy: Vec<[f32; 3]> = (0..IBL_PROBE_BUCKETS)
        .map(|index| {
            let center = bucket_to_direction(index, IBL_PROBE_RESOLUTION);
            eval_probe_bucket(center, &buckets[index as usize])
        })
        .collect();
    let probe16 = IblProbe16Summary {
        resolution: IBL_PROBE_RESOLUTION,
        buckets: IBL_PROBE_BUCKETS,
        directions,
        center_energy,
    };

    let (capture_count, last_hash) = gpu.bake_state();
    // 捕获的 GPU 耗时：普通帧仅 µs 级噪声，取 >0.1ms 样本才算真捕帧
    const CAPTURE_NOISE_MS: f32 = 0.1;
    let samples = world
        .get_resource::<PerfLedger>()
        .map(|perf| perf.snapshot())
        .unwrap_or_default();
    let last_capture_gpu_ms = samples
        .iter()
        .rev()
        .map(|s| s.gpu_ibl_capture_ms)
        .find(|ms| *ms > CAPTURE_NOISE_MS);
    let window_max_gpu_ms = samples
        .iter()
        .map(|s| s.gpu_ibl_capture_ms)
        .fold(0.0f32, f32::max);
    let gpu_lighting_ms_p50 = world
        .get_resource::<PerfLedger>()
        .and_then(|perf| perf.percentile(0.5, |s| s.gpu_lighting_ms));

    Ok(IblStatsSnapshot {
        settings,
        gpu: Some(IblGpuStatsSnapshot {
            sh_l2,
            probe16,
            self_check: IblSelfCheckSnapshot {
                valid: capture_count > 0,
                l0_rel_error: stats.first().copied(),
                normal_max_rel_error,
                normal_rel_errors,
            },
            capture: IblCaptureSnapshot {
                count: capture_count,
                last_hash,
                last_capture_gpu_ms,
                window_max_gpu_ms,
            },
            gpu_lighting_ms_p50,
        }),
    })
}
