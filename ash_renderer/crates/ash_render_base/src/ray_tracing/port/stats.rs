//! `ray_tracing_stats` 与 `ray_tracing_census` 控制面：能力分位、BLAS/TLAS 账、
//! fence 同步保护下的调试统计读数与地址表/实例数组字节对照。

use bevy::prelude::World;

use ash_common::bytes::{read_f32_le, read_u32_le, read_u64_le};
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use ash_render_core::core::device::one_shot_readback::readback_buffer;
use ash_render_core::core::port_error::{
    port_internal as internal_err, port_read_buffer as read_buffer, port_res as res,
    port_res_mut as res_mut, PortError,
};
use ash_render_core::core::frame_pool::FramePool;
use ash_render_core::resident::tables::instance_table::{
    InstanceTable, BLAS_ADDRESS_SIZE, TLAS_INSTANCE_SIZE,
};
use ash_render_core::stats::perf_ledger::PerfLedger;

use super::super::config::RayTracingSettings;
use super::super::ray_tracing_gpu::RayTracingGpu;
use super::super::resources::RAY_TRACING_STATS_SIZE;

/// 硬件能力明细快照。
#[derive(Clone, Debug)]
pub struct RayTracingSupportSnapshot {
    pub enabled: bool,
    pub buffer_device_address: bool,
    pub acceleration_structure: bool,
    pub ray_query: bool,
    pub acceleration_structure_ext: bool,
    pub ray_query_ext: bool,
    pub deferred_host_operations: bool,
    pub missing: String,
}

/// BLAS 统计快照。
#[derive(Clone, Copy, Debug)]
pub struct RayTracingBlasStats {
    pub count: usize,
    pub pending: usize,
    pub bytes: u64,
}

/// TLAS 统计快照。
#[derive(Clone, Copy, Debug)]
pub struct RayTracingTlasStats {
    pub instances: u32,
    pub capacity: u32,
    pub bytes: u64,
}

/// 调试视图统计快照。
#[derive(Clone, Copy, Debug)]
pub struct RayTracingDebugStats {
    pub enabled: bool,
    pub rays: u32,
    pub hits: u32,
    pub hit_rate: f64,
    pub last_tlas_ms: f32,
    pub last_rays_ms: f32,
}

/// `ash_renderer/ray_tracing_stats` 结构化返回。
#[derive(Clone, Debug)]
pub struct RayTracingStatsSnapshot {
    pub enabled: bool,
    pub supported: bool,
    pub view: u32,
    pub support: RayTracingSupportSnapshot,
    pub blas: RayTracingBlasStats,
    pub tlas: RayTracingTlasStats,
    pub debug: RayTracingDebugStats,
}

/// 读取光线求交能力、BLAS/TLAS 账、调试射线计数与两段 GPU 毫秒。
/// 调试统计读回前先校验最近已提交槽位并等待其帧 fence，杜绝未同步读或读到未分配缓冲。
///
/// # Errors
/// 设备资源缺席、fence 等待或统计缓冲/计时读回失败。
pub fn read_ray_tracing_stats(world: &mut World) -> Result<RayTracingStatsSnapshot, PortError> {
    let caps = res::<Context>(world)?.ray_tracing_support();
    let supported = caps.enabled();
    let settings = world
        .get_resource::<RayTracingSettings>()
        .map_or_else(RayTracingSettings::default, |s| *s);
    let (blas_count, blas_pending, blas_bytes, tlas_capacity, tlas_bytes, instances, submitted_slot) =
        match world.get_resource::<RayTracingGpu>() {
            Some(gpu) => {
                let s = gpu.ray().stats();
                (
                    s.blas_count,
                    s.blas_pending,
                    s.blas_bytes,
                    s.tlas_capacity,
                    s.tlas_bytes,
                    gpu.last_instances(),
                    gpu.debug_targets().last_submitted_slot(),
                )
            }
            None => (0, 0, 0, 0, 0, 0, None),
        };
    let debug_active = supported && settings.enabled && settings.debug;
    let (rays, hits) = if debug_active
        && let Some(done_slot) = submitted_slot
    {
        // 等该槽位上一轮提交的帧 fence，确保 GPU 对 stats[done_slot] 的写入已落定并宿主可见。
        if let Some(frames) = world.get_resource::<FramePool>() {
            frames
                .wait_slot_fence(done_slot)
                .map_err(internal_err("等待光线求交调试槽位 fence 失败"))?;
        }
        match world.get_resource_mut::<RayTracingGpu>() {
            Some(mut gpu) => match gpu.debug_targets_mut().stats_buffer(done_slot) {
                Some(buf) => {
                    let bytes = read_buffer(
                        buf,
                        RAY_TRACING_STATS_SIZE as usize,
                        "光线求交统计缓冲读失败",
                    )?;
                    (
                        read_u32_le(&bytes, 0)
                            .ok_or_else(|| PortError::internal("光线求交射线数解包越界"))?,
                        read_u32_le(&bytes, 4)
                            .ok_or_else(|| PortError::internal("光线求交命中数解包越界"))?,
                    )
                }
                None => (0, 0),
            },
            None => (0, 0),
        }
    } else {
        (0, 0)
    };
    let (ray_tracing_tlas_ms, ray_tracing_rays_ms) = world
        .get_resource::<PerfLedger>()
        .and_then(PerfLedger::latest)
        .map_or((0.0, 0.0), |s| {
            (s.gpu_ray_tracing_tlas_ms, s.gpu_ray_tracing_rays_ms)
        });
    let (rays, hits, hit_rate, last_rays_ms) = if debug_active {
        let rate = if rays > 0 {
            f64::from(hits) / f64::from(rays)
        } else {
            0.0
        };
        (rays, hits, rate, ray_tracing_rays_ms)
    } else {
        (0, 0, 0.0, 0.0)
    };
    let last_tlas_ms = if settings.enabled {
        ray_tracing_tlas_ms
    } else {
        0.0
    };
    Ok(RayTracingStatsSnapshot {
        enabled: supported && settings.enabled,
        supported,
        view: settings.view,
        support: RayTracingSupportSnapshot {
            enabled: supported,
            buffer_device_address: caps.caps.buffer_device_address,
            acceleration_structure: caps.caps.acceleration_structure,
            ray_query: caps.caps.ray_query,
            acceleration_structure_ext: caps.caps.ext_acceleration_structure,
            ray_query_ext: caps.caps.ext_ray_query,
            deferred_host_operations: caps.caps.ext_deferred_host_operations,
            missing: caps.missing(),
        },
        blas: RayTracingBlasStats {
            count: blas_count,
            pending: blas_pending,
            bytes: blas_bytes,
        },
        tlas: RayTracingTlasStats {
            instances,
            capacity: tlas_capacity,
            bytes: tlas_bytes,
        },
        debug: RayTracingDebugStats {
            enabled: debug_active,
            rays,
            hits,
            hit_rate,
            last_tlas_ms,
            last_rays_ms,
        },
    })
}

/// `ash_renderer/ray_tracing_census` 请求参数。
#[derive(serde::Deserialize, Default)]
pub struct RayTracingCensusParams {
    #[serde(default)]
    pub slots: Option<u32>,
    #[serde(default)]
    pub instances: Option<u32>,
}

/// BLAS 地址表非零槽行。
#[derive(Clone, Copy, Debug)]
pub struct RayTracingAddressRow {
    pub slot: usize,
    pub address: u64,
}

/// 单个帧槽的 BLAS 地址表抽样。
#[derive(Clone, Debug)]
pub struct RayTracingAddressTableSlot {
    pub frame_slot: usize,
    pub nonzero: Vec<RayTracingAddressRow>,
}

/// TLAS 实例数组解码行。
#[derive(Clone, Debug)]
pub struct RayTracingTlasInstanceRow {
    pub index: usize,
    pub transform: [f32; 12],
    pub custom_index: u32,
    pub mask: u32,
    pub sbt_offset: u32,
    pub flags: u32,
    pub address: u64,
}

/// `ash_renderer/ray_tracing_census` 结构化返回。
#[derive(Clone, Debug)]
pub enum RayTracingCensusSnapshot {
    Unavailable {
        supported: bool,
    },
    Active {
        slot: usize,
        used_object_slots: u32,
        address_tables: Vec<RayTracingAddressTableSlot>,
        instances: Vec<RayTracingTlasInstanceRow>,
    },
}

/// 读取各帧槽 BLAS 地址表与当前槽 TLAS 实例数组字节对照（只读取证）。
///
/// # Errors
/// 设备/帧池/实例表资源缺席，或缓冲回读/解码失败。
pub fn read_ray_tracing_census(
    p: RayTracingCensusParams,
    world: &mut World,
) -> Result<RayTracingCensusSnapshot, PortError> {
    let supported = res::<Context>(world)?.ray_tracing_support().enabled();
    let Some(rt_gpu) = world.get_resource::<RayTracingGpu>() else {
        return Ok(RayTracingCensusSnapshot::Unavailable { supported });
    };
    if !supported {
        return Ok(RayTracingCensusSnapshot::Unavailable { supported });
    }
    let tlas_slot = rt_gpu.pickable_tlas_slot();
    let slot = tlas_slot.unwrap_or_else(|| {
        world
            .get_resource::<FramePool>()
            .map_or(0, FramePool::current_index)
    });
    let used = res::<InstanceTable>(world)?.used_object_slots();
    let n_slots = used.min(p.slots.unwrap_or(16).min(64)) as usize;
    let mut address_tables = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT);
    for frame in 0..MAX_FRAMES_IN_FLIGHT {
        let bytes = {
            let mut tables = res_mut::<InstanceTable>(world)?;
            match tables.blas_address_ring(frame) {
                Some(ring) => read_buffer(
                    ring,
                    n_slots * BLAS_ADDRESS_SIZE as usize,
                    "BLAS 地址表读失败",
                )?,
                None => Vec::new(),
            }
        };
        let mut nonzero = Vec::new();
        for s in 0..n_slots {
            let offset = s * BLAS_ADDRESS_SIZE as usize;
            if offset + 8 > bytes.len() {
                break;
            }
            let address = read_u64_le(&bytes, offset)
                .ok_or_else(|| PortError::internal("BLAS 地址解包越界"))?;
            if address != 0 {
                nonzero.push(RayTracingAddressRow { slot: s, address });
            }
        }
        address_tables.push(RayTracingAddressTableSlot {
            frame_slot: frame,
            nonzero,
        });
    }
    let count = if tlas_slot.is_some() {
        world
            .get_resource::<RayTracingGpu>()
            .map_or(0, RayTracingGpu::last_instances)
            .min(p.instances.unwrap_or(8).min(64))
    } else {
        0
    };
    if let Some(done_slot) = tlas_slot
        && count > 0
        && let Some(frames) = world.get_resource::<FramePool>()
    {
        frames
            .wait_slot_fence(done_slot)
            .map_err(internal_err("等待 TLAS 槽位 fence 失败"))?;
    }
    let buffer = res::<InstanceTable>(world)?.tlas_instance_buffer(slot);
    let mut bytes = vec![0u8; count as usize * TLAS_INSTANCE_SIZE as usize];
    if let Some(buffer) = buffer
        && !bytes.is_empty()
    {
        let ctx = res::<Context>(world)?;
        readback_buffer(ctx, buffer, &mut bytes).map_err(internal_err("TLAS 实例数组读回失败"))?;
    }
    let mut instances = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let base = i * TLAS_INSTANCE_SIZE as usize;
        let mut transform = [0.0f32; 12];
        for (k, out) in transform.iter_mut().enumerate() {
            *out = read_f32_le(&bytes, base + k * 4)
                .ok_or_else(|| PortError::internal("TLAS 矩阵解包越界"))?;
        }
        let custom_index_mask = read_u32_le(&bytes, base + 48)
            .ok_or_else(|| PortError::internal("TLAS custom_index 解包越界"))?;
        let sbt_flags = read_u32_le(&bytes, base + 52)
            .ok_or_else(|| PortError::internal("TLAS flags 解包越界"))?;
        let address = read_u64_le(&bytes, base + 56)
            .ok_or_else(|| PortError::internal("TLAS BLAS 地址解包越界"))?;
        instances.push(RayTracingTlasInstanceRow {
            index: i,
            transform,
            custom_index: custom_index_mask & 0xFFFFFF,
            mask: custom_index_mask >> 24,
            sbt_offset: sbt_flags & 0xFFFFFF,
            flags: sbt_flags >> 24,
            address,
        });
    }
    Ok(RayTracingCensusSnapshot::Active {
        slot,
        used_object_slots: used,
        address_tables,
        instances,
    })
}
