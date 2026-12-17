//! resize 单元：吸收窗口 resize 消息、裁决"本帧整帧让路"还是"帧首按需重建"
//!（[`ResizeGate`]），以及尺寸相关资源的单次 `device_wait_idle` 统一重建
//!（[`rebuild_size_dependent`]，同步纳管全部 11 项子系统含 [`GiGpu`]）。

use bevy::{prelude::*, window::WindowResized};

use crate::{
    common::error_syntax::ResultTierExt,
    render::{
        Context, DebugDrawGpu, GiGpu, ReflectionGpu, ShadowGpu, SsaoGpu, VisibilityGpu,
        MAX_FRAMES_IN_FLIGHT,
    },
};

use crate::driver::render_loop::frame_input::{FrameGpuInput, RayTracingInput};
use crate::driver::render_loop::prepare::{ClusterInput, PostInput};

/// 坑：Windows 最小化即发 `Resized(0,0)`，此后对旧 swapchain 的 `acquire` 无限阻塞，
/// 而阻塞点在 runner 的 `app.update()` 里——消息泵冻死，任务栏"还原"永远点不到。
/// 对策：最小化整帧让路，不碰 Vulkan。
///
/// 尺寸变化只标 pending、帧首按需重建——acquire 永远落在新 swapchain 上，拖拽中帧循环
/// 持续流动（宁可渲染卡顿，不要冻结）。
#[derive(Default)]
pub(super) struct ResizeGate {
    /// 最新一条 resize 消息是 (0,0) = 窗口最小化中
    minimized: bool,
    /// 尺寸变了 / 驱动报次优，下个帧首按需重建（多设无害，rebuild 幂等）
    pending: bool,
}

impl ResizeGate {
    /// 吸收本帧 resize 消息；返回 `true` = 窗口最小化中，调用方本帧整帧让路。
    /// 让路是正常流程而非失败，不走错误通道、不打日志。
    pub(super) fn yield_minimized(&mut self, resized: &mut MessageReader<WindowResized>) -> bool {
        for msg in resized.read() {
            if msg.width == 0.0 || msg.height == 0.0 {
                self.minimized = true;
            } else {
                self.minimized = false;
                self.pending = true;
            }
        }
        self.minimized
    }

    /// pending 帧首按需重建（宿主 resize 消息 / swapchain 次优或过时都算）：
    /// 重建全部成功才清，失败原样保留，下个帧首重试。
    pub(super) fn rebuild_if_pending(
        &mut self,
        swapchain_pending: bool,
        rebuild: impl FnOnce() -> Result<(), BevyError>,
    ) -> Result<(), BevyError> {
        if !self.pending && !swapchain_pending {
            return Ok(());
        }
        rebuild()?;
        self.pending = false;
        Ok(())
    }
}

/// 统一 resize 的全部尺寸相关子系统引用束（含 `GiGpu`，收拢入参消除 `too_many_arguments`）。
pub(super) struct ResizeTargets<'a, 'w, 's> {
    pub(super) gpu: &'a mut FrameGpuInput<'w, 's>,
    pub(super) visibility: &'a mut VisibilityGpu,
    pub(super) post: &'a mut PostInput<'w>,
    pub(super) cluster: &'a mut ClusterInput<'w, 's>,
    pub(super) ray_tracing: &'a mut RayTracingInput<'w>,
    pub(super) ssao: &'a mut SsaoGpu,
    pub(super) reflection: &'a mut ReflectionGpu,
    pub(super) shadow: &'a mut ShadowGpu,
    pub(super) gi: &'a mut GiGpu,
    pub(super) debug_draw: &'a mut DebugDrawGpu,
}

/// 尺寸变化 → 帧首统一重建（时机在 `acquire_index` 之前）：
/// 仅当 swapchain 确实需要重建时在入口执行**唯一 1 次** `device_wait_idle()`，
/// 随后全部 11 项子系统（含 [`GiGpu`]）依次调用无重复等待的 `*_idle` 接口同步重建。
pub(super) fn rebuild_size_dependent(t: ResizeTargets<'_, '_, '_>) -> Result<(), BevyError> {
    let ctx: &Context = &t.gpu.ctx;
    if !t
        .gpu
        .swapchain
        .needs_rebuild(ctx)
        .or_warn("查询表面尺寸失败，下帧重试")?
    {
        return Ok(());
    }
    // 唯一一次全设备排空：确保在飞帧完全退出，后续 11 项子系统均走 `*_idle` 零重复等待。
    // # Safety: `ctx.device` 在主线程存活期内有效。
    unsafe { ctx.device.device_wait_idle() }.or_warn("resize 排空失败，下帧重试")?;
    t.gpu
        .swapchain
        .rebuild_idle(ctx)
        .or_warn("resize 后重建失败，下帧重试")?;
    let extent = t.gpu.swapchain.extent;

    if let Some(rt_gpu) = t.ray_tracing.gpu.as_mut() {
        rt_gpu
            .resize_idle(ctx, extent)
            .or_fatal("光线求交调试图重建失败，渲染链无法继续")?;
    }
    t.gpu
        .frames
        .rebuild_depth_idle(ctx, extent)
        .or_fatal("深度附件重建失败，渲染链无法继续")?;
    t.visibility
        .resize_idle(ctx, extent, &per_slot(|s| t.gpu.frames.depth_image(s)))
        .or_fatal("Hi-Z 金字塔重建失败，渲染链无法继续")?;
    t.post
        .gpu
        .resize_idle(ctx, extent)
        .or_fatal("后处理链（Bloom/SMAA）重建失败，渲染链无法继续")?;
    t.post
        .gbuffer
        .resize_idle(ctx, extent, &per_slot(|s| t.gpu.frames.depth_view(s)))
        .or_fatal("G-buffer 附件重建失败，渲染链无法继续")?;
    t.cluster
        .gpu
        .resize_idle(ctx, extent)
        .or_fatal("光源分簇 cluster 表重建失败，渲染链无法继续")?;
    t.ssao
        .resize_idle(ctx, extent)
        .or_fatal("SSAO 目标重建失败，渲染链无法继续")?;
    t.reflection
        .resize_idle(ctx, extent)
        .or_fatal("反射目标重建失败，渲染链无法继续")?;
    t.shadow
        .resize_idle(ctx, extent)
        .or_fatal("阴影遮罩目标重建失败，渲染链无法继续")?;
    t.gi.resize_idle(ctx, extent)
        .or_fatal("GI SCGI 目标重建失败，渲染链无法继续")?;
    t.debug_draw
        .resize_idle(ctx, extent)
        .or_fatal("选中描边剪影掩码重建失败，渲染链无法继续")?;

    info!(
        "[resize] 统一重建完成 {}x{}（device_wait_idle=1，12 项子系统含 GiGpu 与 DebugDrawGpu）",
        extent.width, extent.height,
    );
    Ok(())
}

/// 逐帧槽收集（重建入参：深度 image/view）。
fn per_slot<T>(f: impl FnMut(usize) -> T) -> Vec<T> {
    (0..MAX_FRAMES_IN_FLIGHT).map(f).collect()
}
