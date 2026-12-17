//! ash 帧循环系统本体：一次 update = 一帧，按四阶段清晰编排（直接传递 `&mut FrameCoreInput`，
//! 零中间上下文结构体倒手）：
//! 1. [`run_scene_stage`]：DrawList 增量组装 → 视图/灯光/IBL/AABB/阴影与分簇 UBO → 四实例环写入；
//! 2. [`run_feature_stage`]：骨架光追就绪 → 皮肤前光照/反射与主帧 UBO → 可见性/阴影/透明/调试/后链备料；
//! 3. [`run_submit_stage`]：组装 `RenderFeatures` → 录制提交 → 发布 `on_submitted` → present → 帧样本入账；
//! 4. [`record_frame_trace`]：按单一真源 `FRAME_STAGES` 将全部阶段自报状态与 GPU 毫秒写入 [`crate::render::FrameTrace`]。
//!
//! 帧槽与错误边界：最小化与 acquire `OUT_OF_DATE` 提前让路；acquire 之后的 Vulkan 真失败必须致命退出，
//! present 真失败先完成 `advance` 保帧槽账本一致再冒泡。

use bevy::{ecs::system::NonSendMarker, prelude::*};

use ash_macros::system;

use crate::common::error_syntax::{fatal, ResultTierExt};
use crate::driver::{diagnostics::FrameStopwatch, resize::rebuild_size_dependent};

use super::feature_stage::run_feature_stage;
use super::frame_input::{FrameCoreInput, FrameInput};
use super::scene_stage::run_scene_stage;
use super::stage_state::{apply_frame_trace, FrameOutcomes};
use super::submit_stage::run_submit_stage;

/// ash 帧循环系统（注册与排序在 [`crate::driver`]；四阶段编排见模块文档）。
#[system]
pub(crate) fn draw_frame(
    mut input: FrameInput,
    _main_thread: NonSendMarker,
) -> Result<(), BevyError> {
    input.core.skin.gi.gpu.invalidate_frame_submission();
    if crate::common::error::fatal_pending() {
        return Ok(());
    }
    if input.core.scratch.gate.yield_minimized(&mut input.core.gpu.resized) {
        return Ok(());
    }
    let swapchain_pending = input.core.gpu.swapchain.pending_rebuild();
    let mut gate = std::mem::take(&mut *input.core.scratch.gate);
    let resize_res = gate.rebuild_if_pending(swapchain_pending, || {
        let (gpu, packs, effects) = input.split_for_resize();
        rebuild_size_dependent(gpu, packs, effects)
    });
    *input.core.scratch.gate = gate;
    resize_res?;

    let mut watch = FrameStopwatch::start(&mut input.core.timing.perf);
    input
        .core
        .gpu
        .frames
        .wait_for_slot()
        .or_fatal("帧槽等待/重置失败，渲染链无法继续")?;
    let slot = input.core.gpu.frames.current_index();
    watch.wait_slot_done(&mut input.core.timing.timer, slot)?;
    input
        .core
        .skin
        .gi
        .gpu
        .on_slot_ready(slot)
        .or_fatal("GI 帧槽统计收割失败，渲染链无法继续")?;

    let index = input
        .core
        .gpu
        .swapchain
        .acquire_index(input.core.gpu.frames.current().image_available)?;
    watch.acquire_done();
    let extent = input.core.gpu.swapchain.extent;
    input.core.timing.frame_trace.begin_frame();

    let prepared_scene = run_scene_stage(&mut input.core, slot, extent, &mut watch)?;
    let (outcomes, present_failure) = {
        let prepared_features = run_feature_stage(
            &prepared_scene,
            slot,
            extent,
            &mut watch,
            &mut input.core,
            &mut input.ray_tracing,
            &input.transparent,
        )?;
        let outcomes = prepared_features.outcomes;
        let receipt = run_submit_stage(
            &prepared_scene,
            prepared_features,
            slot,
            index,
            extent,
            watch,
            &mut input.core,
        )?;
        input
            .transparent
            .gpu
            .on_submitted(slot, receipt.has_transparent);
        if let Some(rt_gpu) = input.ray_tracing.gpu.as_deref_mut() {
            rt_gpu.on_submitted(slot, receipt.has_rt_debug);
        }
        (outcomes, receipt.present_failure)
    };

    record_frame_trace(&mut input.core, &outcomes);
    input.core.aux.visibility.gpu.on_submitted(slot);
    input.core.gpu.frames.advance();
    match present_failure {
        Some(e) => Err(fatal("present 失败，渲染链无法继续", e)),
        None => Ok(()),
    }
}

/// 阶段 4：将本帧全部阶段自报状态与已打点 GPU 毫秒写入 [`crate::render::FrameTrace`]。
fn record_frame_trace(core: &mut FrameCoreInput<'_, '_>, outcomes: &FrameOutcomes) {
    let latest = core
        .timing
        .timer
        .enabled
        .then(|| core.timing.perf.latest())
        .flatten();
    apply_frame_trace(
        &mut core.timing.frame_trace,
        outcomes,
        &core.skin.ibl.settings,
        &core.scene.sky,
        latest,
    );
}
