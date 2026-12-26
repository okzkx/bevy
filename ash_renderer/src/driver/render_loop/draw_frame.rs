//! ash 帧循环系统本体：一次 update = 一帧，按场景备料 → 功能备料 → 录制提交 → 追踪入账编排
//!（直接传递 `&mut FrameCoreInput`，零中间上下文结构体倒手）：
//! - [`run_scene_stage`]：DrawList 增量组装 → 视图/灯光/IBL/AABB/阴影与分簇 UBO → 四实例环写入；
//! - [`run_feature_stage`]：基础光追就绪 → 特性前光照/反射与主帧 UBO → 可见性/阴影/透明/调试/后链备料；
//! - [`run_submit_stage`]：组装 `RenderFeatures` → 录制提交 → 发布 `on_submitted` → present → 帧样本入账；
//! - 帧尾调用 [`apply_frame_trace`] 按单一真源 `FRAME_STAGES` 将各段自报状态与 GPU 毫秒写入 [`crate::render::FrameTrace`]。
//!
//! 帧槽与错误边界：最小化与 acquire `OUT_OF_DATE` 提前让路；acquire 之后的 Vulkan 真失败必须致命退出，
//! present 真失败先完成 `advance` 保帧槽账本一致再冒泡。

use bevy::{ecs::system::NonSendMarker, prelude::*};

use ash_macros::system;

use crate::common::error_syntax::{fatal, warning, ResultTierExt};
use crate::driver::{diagnostics::FrameStopwatch, resize::rebuild_size_dependent};

use super::feature_stage::run_feature_stage;
use super::frame_input::FrameInput;
use super::scene_stage::run_scene_stage;
use super::stage_state::apply_frame_trace;
use super::submit_stage::run_submit_stage;

/// ash 帧循环系统（注册与排序在 [`crate::driver`]；四阶段编排见模块文档）。
#[system]
pub(crate) fn draw_frame(
    mut input: FrameInput,
    _main_thread: NonSendMarker,
) -> Result<(), BevyError> {
    input.core.aux.feature_host.on_frame_begin_all();
    if crate::common::error::fatal_pending() {
        return Ok(());
    }
    if input.core.scratch.gate.yield_minimized(&mut input.core.gpu.resized) {
        return Ok(());
    }
    let swapchain_pending = input.core.gpu.swapchain.pending_rebuild();
    let mut gate = std::mem::take(&mut *input.core.scratch.gate);
    let resize_res = gate.rebuild_if_pending(swapchain_pending, || {
        let (gpu, packs, feature_host) = input.split_for_resize();
        rebuild_size_dependent(gpu, packs, feature_host)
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
        .aux
        .feature_host
        .on_slot_ready_all(slot)
        .or_fatal("独立通道帧槽就绪回调失败，渲染链无法继续")?;

    let Some(index) = input
        .core
        .gpu
        .swapchain
        .acquire_index(input.core.gpu.frames.current().image_available)
        .or_fatal("acquire 失败，渲染链无法继续")?
    else {
        return Err(warning("swapchain 过时，本帧作废让路，下个帧首重建"));
    };
    watch.acquire_done();
    let extent = input.core.gpu.swapchain.extent;
    input.core.timing.frame_trace.begin_frame();

    let prepared_scene = run_scene_stage(&mut input.core, slot, extent, &mut watch)?;
    let (outcomes, present_failure) = {
        let prepared_features = run_feature_stage(
            &prepared_scene,
            slot,
            index,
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

    let latest = input
        .core
        .timing
        .timer
        .enabled
        .then(|| input.core.timing.perf.latest())
        .flatten();
    apply_frame_trace(
        &mut input.core.timing.frame_trace,
        &outcomes,
        &input.core.scene.sky,
        &input.core.aux.feature_host,
        latest,
    );
    input.core.aux.visibility.gpu.on_submitted(slot);
    input.core.gpu.frames.advance();
    match present_failure {
        Some(e) => Err(fatal("present 失败，渲染链无法继续", e)),
        None => Ok(()),
    }
}
