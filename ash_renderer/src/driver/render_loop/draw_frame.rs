//! ash 帧循环系统本体：一次 update = 一帧，按四阶段清晰编排：
//! 1. [`prepare_scene_and_ubos`]：DrawList 增量组装 → 视图/灯光/IBL/AABB/阴影与分簇 UBO → 四实例环写入；
//! 2. [`prepare_features`]：求交器（先于 GI 与阴影就绪 `ray_set`）→ SSAO/GI/SSR/帧 UBO → 可见性/缺口/UI/后链备料；
//! 3. [`record_and_present`]：组装 `RenderFeatures` → 录制提交 → 发布 `on_submitted` → present → 帧样本入账；
//! 4. [`record_frame_trace`]：把 28 段自报状态与已打点 GPU 毫秒写入 [`crate::render::FrameTrace`]。
//!
//! 帧槽与错误边界：最小化与 acquire `OUT_OF_DATE` 提前让路；acquire 之后的 Vulkan 真失败必须致命退出，
//! present 真失败先完成 `advance` 保帧槽账本一致再冒泡。

use ash::vk;
use bevy::{ecs::system::NonSendMarker, prelude::*};

use ash_macros::system;

use crate::common::error_syntax::{fatal, ResultTierExt};
use crate::driver::{diagnostics::FrameStopwatch, resize::rebuild_size_dependent};
use crate::render::CoreRenderPacksBorrow;

use super::feature_stage::{run_feature_stage, FeaturePrepCtx};
use super::frame_input::{FrameInput, RayTracingInput};
use super::prepare::TransparentInput;
use super::scene_stage::run_scene_stage;
use super::stage_state::{apply_frame_trace, FrameOutcomes, PreparedFeatures, ScenePrepared};
use super::submit_stage::{run_submit_stage, RecordCtx, SubmitReceipt};

/// ash 帧循环系统（注册与排序在 [`crate::driver`]；四阶段编排见模块文档）。
#[system]
pub(crate) fn draw_frame(
    mut input: FrameInput,
    _main_thread: NonSendMarker,
) -> Result<(), BevyError> {
    input.gi.gpu.invalidate_frame_submission();
    if crate::common::error::fatal_pending() {
        return Ok(());
    }
    if input.gate.yield_minimized(&mut input.gpu.resized) {
        return Ok(());
    }
    input
        .gate
        .rebuild_if_pending(input.gpu.swapchain.pending_rebuild(), || {
            rebuild_size_dependent(
                &mut input.gpu,
                CoreRenderPacksBorrow {
                    ray_tracing: input.ray_tracing.gpu.as_deref_mut(),
                    visibility: &mut input.visibility.gpu,
                    gbuffer: &mut input.post.gbuffer,
                    lighting: &mut input.cluster.gpu,
                    transparent: &mut input.transparent.gpu,
                    ibl: &mut input.ibl.gpu,
                    shadow: &mut input.shadow.gpu,
                    gi: &mut input.gi.gpu,
                    ssao: &mut input.ssao.gpu,
                    reflection: &mut input.reflection.gpu,
                    post: &mut input.post.gpu,
                    debug_draw: &mut input.debug_draw.gpu,
                    overlay: &mut input.overlay.gpu,
                },
                &mut input.effects,
            )
        })?;

    let mut watch = FrameStopwatch::start(&mut input.timing.perf);
    input
        .gpu
        .frames
        .wait_for_slot()
        .or_fatal("帧槽等待/重置失败，渲染链无法继续")?;
    let slot = input.gpu.frames.current_index();
    watch.wait_slot_done(&mut input.timing.timer, slot)?;
    input
        .gi
        .gpu
        .on_slot_ready(slot)
        .or_fatal("GI 帧槽统计收割失败，渲染链无法继续")?;

    let index = input
        .gpu
        .swapchain
        .acquire_index(input.gpu.frames.current().image_available)?;
    watch.acquire_done();
    let extent = input.gpu.swapchain.extent;
    input.frame_trace.begin_frame();

    let prepared_scene = prepare_scene_and_ubos(&mut input, slot, extent, &mut watch)?;
    let (outcomes, present_failure) = {
        let FrameInput {
            gpu,
            timing,
            scene,
            ibl,
            visibility,
            shadow,
            post,
            cluster,
            transparent,
            gap_snapshot,
            overlay,
            debug_draw,
            effects,
            ray_tracing,
            gi,
            gi_local,
            ssao,
            reflection,
            gap_scratch,
            debug_line_scratch,
            emissive_gizmo_cache,
            ..
        } = &mut input;
        let prepared_features = prepare_features(
            &prepared_scene,
            slot,
            extent,
            &mut watch,
            FeaturePrepCtx {
                gpu,
                scene,
                ibl,
                visibility,
                shadow,
                post,
                cluster,
                gap_snapshot,
                overlay,
                debug_draw,
                gi,
                gi_local,
                ssao,
                reflection,
                gap_scratch,
                debug_line_scratch,
                emissive_gizmo_cache,
            },
            ray_tracing,
            transparent,
        )?;
        let outcomes = prepared_features.outcomes;
        let receipt = record_and_present(
            &prepared_scene,
            prepared_features,
            slot,
            index,
            extent,
            watch,
            RecordCtx {
                gpu,
                timing,
                scene,
                ibl,
                visibility,
                post,
                cluster,
                overlay,
                gi,
                ssao,
                reflection,
                effects,
            },
        )?;
        transparent.gpu.on_submitted(slot, receipt.has_transparent);
        if let Some(rt_gpu) = ray_tracing.gpu.as_deref_mut() {
            rt_gpu.on_submitted(slot, receipt.has_rt_debug);
        }
        (outcomes, receipt.present_failure)
    };

    record_frame_trace(&mut input, &outcomes);
    input.visibility.gpu.on_submitted(slot);
    input.gpu.frames.advance();
    match present_failure {
        Some(e) => Err(fatal("present 失败，渲染链无法继续", e)),
        None => Ok(()),
    }
}

/// 阶段 1：DrawList 增量组装、视图/灯光/IBL/AABB/阴影与分簇 UBO 写入，以及四实例环写入。
fn prepare_scene_and_ubos(
    input: &mut FrameInput,
    slot: usize,
    extent: vk::Extent2D,
    watch: &mut FrameStopwatch,
) -> Result<ScenePrepared, BevyError> {
    run_scene_stage(input, slot, extent, watch)
}

/// 阶段 2：求交器先于 GI 与 RT 阴影就绪 `ray_set`，随后完成全部渲染功能备料与主帧 UBO 写入。
fn prepare_features<'rt, 't>(
    sc: &ScenePrepared,
    slot: usize,
    extent: vk::Extent2D,
    watch: &mut FrameStopwatch,
    ctx: FeaturePrepCtx<'_, '_, '_>,
    ray_tracing: &'rt mut RayTracingInput<'_>,
    transparent: &'t TransparentInput<'_>,
) -> Result<PreparedFeatures<'rt, 't>, BevyError> {
    run_feature_stage(sc, slot, extent, watch, ctx, ray_tracing, transparent)
}

/// 阶段 3：录制提交、发布 `on_submitted`、present 与帧样本入账。
fn record_and_present(
    sc: &ScenePrepared,
    pf: PreparedFeatures<'_, '_>,
    slot: usize,
    index: u32,
    extent: vk::Extent2D,
    watch: FrameStopwatch,
    ctx: RecordCtx<'_, '_, '_>,
) -> Result<SubmitReceipt, BevyError> {
    run_submit_stage(sc, pf, slot, index, extent, watch, ctx)
}

/// 阶段 4：将本帧全部 28 段自报状态与已打点 GPU 毫秒写入 [`crate::render::FrameTrace`]。
fn record_frame_trace(input: &mut FrameInput, outcomes: &FrameOutcomes) {
    let latest = input
        .timing
        .timer
        .enabled
        .then(|| input.timing.perf.latest())
        .flatten();
    apply_frame_trace(
        &mut input.frame_trace,
        outcomes,
        &input.ibl.settings,
        &input.scene.sky,
        latest,
    );
}
