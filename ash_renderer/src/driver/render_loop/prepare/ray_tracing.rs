//! 求交器帧侧薄壳：同步 BLAS 地址表，再把帧准备委派给 [`crate::render::RayTracingGpu::prepare`]。

use ash::vk;
use bevy::ecs::error::BevyError;
use bevy::prelude::*;

use crate::common::error_syntax::ResultTierExt;
use crate::driver::drawlist::{write_blas_address_rows, write_blas_addresses_slot};
use crate::driver::render_loop::frame_input::RayTracingInput;
use crate::render::{
    Context, FramePool, InstanceTable, MeshPool, RayTracingPrepareInput, RayTracingPrepared,
    SegmentOutcome, TlasDirtyHint,
};
use crate::scene::{InstanceLedger, LodGroups};

/// 帧侧求交备料的只读上下文（收拢入参，消除 `too_many_arguments`）。
pub(in crate::driver) struct RayTracingFrameArgs<'a> {
    pub(in crate::driver) ledger: &'a InstanceLedger,
    pub(in crate::driver) pool: &'a MeshPool,
    pub(in crate::driver) lod_groups: &'a LodGroups,
    pub(in crate::driver) floor_anchor: bool,
    pub(in crate::driver) dirty_models: &'a [Entity],
    pub(in crate::driver) dirty_hint: TlasDirtyHint,
    pub(in crate::driver) slot: usize,
    pub(in crate::driver) instance_count: u32,
    pub(in crate::driver) extent: vk::Extent2D,
}

/// 帧侧编排薄壳：必要时同步 BLAS 地址表，然后委派给 [`crate::render::RayTracingGpu::prepare`]。
pub(in crate::driver) fn prepare_ray_tracing<'a>(
    ray_tracing: &'a mut RayTracingInput<'_>,
    ctx: &Context,
    frames: &FramePool,
    instance_table: &mut InstanceTable,
    args: RayTracingFrameArgs<'_>,
) -> Result<RayTracingPrepared<'a>, BevyError> {
    let Some(settings) = ray_tracing.settings.as_ref().map(|s| **s) else {
        return Ok(RayTracingPrepared {
            draw: None,
            ready_set: None,
            tlas_outcome: SegmentOutcome::NotReady("设备不支持或未初始化"),
            debug_outcome: SegmentOutcome::Disabled("光线求交关"),
        });
    };
    let Some(gpu) = ray_tracing.gpu.as_deref_mut() else {
        let debug_off = if !settings.enabled {
            SegmentOutcome::Disabled("光线求交关")
        } else if settings.debug {
            SegmentOutcome::AutoSkipped("空场")
        } else {
            SegmentOutcome::Disabled("RayTracingSettings.debug=false")
        };
        let tlas_off = if settings.enabled {
            SegmentOutcome::NotReady("求交器资源未就绪")
        } else {
            SegmentOutcome::Disabled("RayTracingSettings.enabled=false")
        };
        return Ok(RayTracingPrepared {
            draw: None,
            ready_set: None,
            tlas_outcome: tlas_off,
            debug_outcome: debug_off,
        });
    };
    if settings.enabled {
        let lod_gen = args.lod_groups.generation();
        if gpu.blas_addresses_stale(args.slot, lod_gen) {
            write_blas_addresses_slot(
                instance_table,
                args.ledger,
                args.pool,
                args.lod_groups,
                gpu.ray_scene(),
                args.slot,
                args.floor_anchor,
            )?;
            gpu.mark_blas_addresses_synced(args.slot, lod_gen);
        } else {
            write_blas_address_rows(
                instance_table,
                args.ledger,
                args.pool,
                args.lod_groups,
                gpu.ray_scene(),
                args.dirty_models,
                args.slot,
                args.floor_anchor,
            )?;
        }
    }
    gpu.prepare(
        RayTracingPrepareInput {
            ctx,
            settings,
            pool: args.pool,
            instance_table,
            dirty_hint: args.dirty_hint,
            dirty_models_empty: args.dirty_models.is_empty(),
            slot: args.slot,
            instance_count: args.instance_count,
            extent: args.extent,
        },
        &mut || frames.wait_all_inflight(),
    )
    .or_fatal("光线求交帧准备失败，渲染链无法继续")
}
