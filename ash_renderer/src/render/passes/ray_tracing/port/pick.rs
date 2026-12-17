//! 硬件 TLAS 单射线场景拾取控制面：供 `scene` 交互层与 `remote` BRP 共用，屏蔽全部 Vulkan 细节。

use bevy::math::Vec3;
use bevy::prelude::World;

use crate::render::core::device::context::Context;
use crate::render::core::port_error::{port_internal as internal_err, PortError};
use crate::render::frame::frame_pool::FramePool;
use crate::render::resident::tables::bindless_texture_table::BindlessTextureTable;
use crate::render::resident::tables::instance_table::InstanceTable;

use super::super::config::RayTracingSettings;
use super::super::ray_tracing_gpu::{RayPickQuery, RayTracingGpu};

/// 硬件 TLAS 单射线命中结果（不透明与镂空裁切实例）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuRayPickHit {
    pub instance_slot: u32,
    pub primitive: u32,
    pub distance: f32,
    pub world_pos: Vec3,
    pub front_face: bool,
}

/// 硬件单射线拾取三态结论：明确区分「正常执行但未命中」与「硬件光追不可用（须走 CPU 兜底）」。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GpuRayPickOutcome {
    Hit(GpuRayPickHit),
    Miss,
    Unavailable,
}

/// 按需派发 1 条计算线程对现役 TLAS 执行单射线拾取（平时零显存、零耗时）。
///
/// 若设备无光追、光追关闭或当前尚无已提交 TLAS，返回 `Ok(GpuRayPickOutcome::Unavailable)`，
/// 由调用方自动切换至 CPU 两阶段拾取兜底。
///
/// # Errors
/// 排空在飞帧、单次命令提交或结果缓冲读取失败。
pub fn gpu_ray_pick(
    world: &mut World,
    origin: Vec3,
    dir: Vec3,
    tmin: f32,
    tmax: f32,
) -> Result<GpuRayPickOutcome, PortError> {
    let enabled = world
        .get_resource::<RayTracingSettings>()
        .is_some_and(|s| s.enabled);
    if !enabled {
        return Ok(GpuRayPickOutcome::Unavailable);
    }
    let has_prereqs = world.contains_resource::<Context>()
        && world.contains_resource::<FramePool>()
        && world.contains_resource::<InstanceTable>()
        && world.contains_resource::<BindlessTextureTable>()
        && world.contains_resource::<RayTracingGpu>();
    if !has_prereqs {
        return Ok(GpuRayPickOutcome::Unavailable);
    }

    // 校验可复用 TLAS 槽位（仅读），若未就绪则无需等在飞帧直接回退 CPU。
    let Some(tlas_slot) = world
        .get_resource::<RayTracingGpu>()
        .and_then(RayTracingGpu::pickable_tlas_slot)
    else {
        return Ok(GpuRayPickOutcome::Unavailable);
    };

    // 先排空在飞帧，保证本槽 TLAS、对象表与队列均无并发读写（SyncVal 零竞争）。
    if let Some(frames) = world.get_resource::<FramePool>() {
        frames
            .wait_all_inflight()
            .map_err(internal_err("单射线拾取等待在飞帧失败"))?;
    }

    let instance_set = world
        .resource::<InstanceTable>()
        .frame_set(tlas_slot);
    let bindless_set = world
        .resource::<BindlessTextureTable>()
        .descriptor_set();

    // 临时取出 RayTracingGpu 以同时借用只读 Context（执行完立即放回，零句柄泄漏）。
    let Some(mut rt_gpu) = world.remove_resource::<RayTracingGpu>() else {
        return Ok(GpuRayPickOutcome::Unavailable);
    };
    let result = {
        let ctx = world.resource::<Context>();
        rt_gpu
            .pick_ray_idle(
                ctx,
                tlas_slot,
                instance_set,
                bindless_set,
                RayPickQuery {
                    origin,
                    dir,
                    tmin,
                    tmax,
                },
            )
            .map_err(internal_err("硬件单射线拾取执行失败"))
    };
    world.insert_resource(rt_gpu);
    result
}
