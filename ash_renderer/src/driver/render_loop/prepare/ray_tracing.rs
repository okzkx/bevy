//! 求交器帧侧编排：TLAS 容量保证 → 光线求交描述符集换绑 → 地址表写入 →
//! 智能 TLAS 跳过/原地更新/全量重建判定 → ② 段录制束（[`RayTracingFrameDraw`]）。

use ash::vk;
use bevy::ecs::error::BevyError;
use bevy::prelude::*;

use crate::common::error_syntax::ResultTierExt;
use crate::driver::drawlist::{write_blas_address_rows, write_blas_addresses_all};
use crate::render::{
    ray_debug_draw, tlas_build_draw, Context, FramePool, InstanceTable, MeshPool,
    RayTracingFrameDraw, SegmentOutcome, TlasBuildMode, MAX_FRAMES_IN_FLIGHT,
};
use crate::scene::{InstanceLedger, LodGroups};

use crate::driver::render_loop::frame_input::RayTracingInput;

/// 场景脏状态输入（用于跳过静态帧 TLAS 重建或走动态 `UPDATE`）。
#[derive(Clone, Copy)]
pub(in crate::driver) struct TlasDirtyHint {
    pub(in crate::driver) scene_clean: bool,
    pub(in crate::driver) model_only: bool,
    pub(in crate::driver) lod_pending: bool,
    pub(in crate::driver) mask_alpha_test: bool,
}

/// draw_frame 的光线求交段跨帧状态（双帧槽独立跟踪已构建版本，静态场景零重复构建）。
pub(in crate::driver) struct RayTracingFrameLocal {
    last_blas_generation: u64,
    /// 场景或变换发生变化时递增的全局代际；`full_epoch` 记录必须全量 `BUILD` 的代际。
    scene_epoch: u64,
    full_epoch: u64,
    slot_built: [bool; MAX_FRAMES_IN_FLIGHT],
    slot_scene_epoch: [u64; MAX_FRAMES_IN_FLIGHT],
    slot_full_epoch: [u64; MAX_FRAMES_IN_FLIGHT],
    slot_blas_generation: [u64; MAX_FRAMES_IN_FLIGHT],
    slot_tlas_generation: [u64; MAX_FRAMES_IN_FLIGHT],
    slot_instance_count: [u32; MAX_FRAMES_IN_FLIGHT],
    slot_mask_alpha_test: [bool; MAX_FRAMES_IN_FLIGHT],
}

impl Default for RayTracingFrameLocal {
    fn default() -> Self {
        Self {
            last_blas_generation: 0,
            scene_epoch: 1,
            full_epoch: 1,
            slot_built: [false; MAX_FRAMES_IN_FLIGHT],
            slot_scene_epoch: [0; MAX_FRAMES_IN_FLIGHT],
            slot_full_epoch: [0; MAX_FRAMES_IN_FLIGHT],
            slot_blas_generation: [u64::MAX; MAX_FRAMES_IN_FLIGHT],
            slot_tlas_generation: [u64::MAX; MAX_FRAMES_IN_FLIGHT],
            slot_instance_count: [0; MAX_FRAMES_IN_FLIGHT],
            slot_mask_alpha_test: [false; MAX_FRAMES_IN_FLIGHT],
        }
    }
}

/// 组装本帧光线求交录制束；静态场景下跳过 TLAS 构建（0 GPU 耗时），仅动态变换走 `UPDATE`。
#[expect(
    clippy::too_many_arguments,
    reason = "帧侧编排函数汇总各渲染资源的借用"
)]
pub(in crate::driver) fn prepare_ray_tracing<'a>(
    ray_tracing: &'a mut RayTracingInput<'_>,
    local: &mut RayTracingFrameLocal,
    ctx: &Context,
    frames: &mut FramePool,
    instance_table: &mut InstanceTable,
    ledger: &InstanceLedger,
    pool: &MeshPool,
    lod_groups: &LodGroups,
    dirty_models: &[Entity],
    dirty_hint: TlasDirtyHint,
    slot: usize,
    instance_count: u32,
    extent: vk::Extent2D,
) -> Result<(Option<RayTracingFrameDraw<'a>>, SegmentOutcome, SegmentOutcome), BevyError> {
    let Some(settings) = ray_tracing.settings.as_ref().map(|s| **s) else {
        return Ok((
            None,
            SegmentOutcome::NotReady("设备不支持或未初始化"),
            SegmentOutcome::Disabled("光线求交关"),
        ));
    };
    if !settings.enabled {
        return Ok((
            None,
            SegmentOutcome::Disabled("RayTracingSettings.enabled=false"),
            SegmentOutcome::Disabled("光线求交关"),
        ));
    }
    let debug_off = if settings.debug {
        SegmentOutcome::AutoSkipped("空场")
    } else {
        SegmentOutcome::Disabled("RayTracingSettings.debug=false")
    };
    let Some(gpu) = ray_tracing.gpu.as_deref_mut() else {
        return Ok((None, SegmentOutcome::NotReady("求交器资源未就绪"), debug_off));
    };
    let (ray, targets, pipelines) = gpu.prepare_parts_mut();
    ray.ensure_tlas_capacity(ctx, instance_count, &mut || frames.wait_all_inflight())
        .or_fatal("TLAS 容量保证失败，渲染链无法继续")?;
    let handles: [vk::AccelerationStructureKHR; MAX_FRAMES_IN_FLIGHT] =
        [ray.tlas_handle(0), ray.tlas_handle(1)];
    let ready = targets
        .ensure_bindings(handles, pool)
        .or_fatal("光线求交描述符集写入失败，渲染链无法继续")?;

    let generation = ray.blas_generation();
    let blas_pending = ray.blas_pending_count();
    let tlas_gen = ray.tlas_generation();
    if generation != local.last_blas_generation {
        local.last_blas_generation = generation;
        write_blas_addresses_all(instance_table, ledger, pool, lod_groups, ray)?;
    }
    write_blas_address_rows(
        instance_table,
        ledger,
        pool,
        lod_groups,
        ray,
        dirty_models,
        slot,
    )?;
    if !ready {
        return Ok((None, SegmentOutcome::AutoSkipped("空场"), debug_off));
    }
    targets
        .clear_stats(slot)
        .or_fatal("光线求交统计缓冲清零失败，渲染链无法继续")?;
    targets.note_instances(instance_count);
    let Some(instance_buffer) = instance_table.tlas_instance_buffer(slot) else {
        return Ok((None, SegmentOutcome::AutoSkipped("空场"), debug_off));
    };
    let instance_address = ctx.buffer_address(instance_buffer);
    let (Some(vertex_base), Some(index_base)) = (pool.vertex_address(), pool.index_address())
    else {
        return Ok((None, SegmentOutcome::AutoSkipped("空场"), debug_off));
    };

    // 场景变动推进代际：纯变换只推进 scene_epoch（允许 UPDATE）；拓扑/材质/LOD/流送变化推进 full_epoch。
    let changed = !dirty_hint.scene_clean || !dirty_models.is_empty();
    if changed {
        local.scene_epoch = local.scene_epoch.wrapping_add(1);
        if !dirty_hint.model_only || dirty_hint.lod_pending {
            local.full_epoch = local.scene_epoch;
        }
    }

    let need_full_build = !local.slot_built[slot]
        || blas_pending > 0
        || generation != local.slot_blas_generation[slot]
        || tlas_gen != local.slot_tlas_generation[slot]
        || instance_count != local.slot_instance_count[slot]
        || dirty_hint.mask_alpha_test != local.slot_mask_alpha_test[slot]
        || local.slot_full_epoch[slot] != local.full_epoch;
    let need_update = !need_full_build && local.slot_scene_epoch[slot] != local.scene_epoch;

    let tlas_build = if instance_count == 0 {
        None
    } else if need_full_build {
        local.slot_built[slot] = true;
        local.slot_scene_epoch[slot] = local.scene_epoch;
        local.slot_full_epoch[slot] = local.full_epoch;
        local.slot_blas_generation[slot] = generation;
        local.slot_tlas_generation[slot] = tlas_gen;
        local.slot_instance_count[slot] = instance_count;
        local.slot_mask_alpha_test[slot] = dirty_hint.mask_alpha_test;
        tlas_build_draw(
            pipelines.tlas_build(),
            instance_count,
            instance_address,
            dirty_hint.mask_alpha_test,
            TlasBuildMode::Build,
        )
    } else if need_update {
        local.slot_scene_epoch[slot] = local.scene_epoch;
        tlas_build_draw(
            pipelines.tlas_build(),
            instance_count,
            instance_address,
            dirty_hint.mask_alpha_test,
            TlasBuildMode::Update,
        )
    } else {
        None
    };

    let tlas_outcome = if tlas_build.is_some() || blas_pending > 0 {
        SegmentOutcome::Recorded
    } else {
        SegmentOutcome::AutoSkipped("静态场景 TLAS 复用")
    };
    let debug = (instance_count > 0 && settings.debug).then(|| {
        ray_debug_draw(
            pipelines.ray_debug(),
            targets.set(slot),
            targets.debug_image(slot).image(),
            extent,
            settings.view,
        )
    });
    let debug_outcome = if settings.debug {
        SegmentOutcome::Recorded
    } else {
        SegmentOutcome::Disabled("RayTracingSettings.debug=false")
    };
    Ok((
        Some(RayTracingFrameDraw::new(
            ray,
            (vertex_base, index_base),
            tlas_build,
            debug,
        )),
        tlas_outcome,
        debug_outcome,
    ))
}
