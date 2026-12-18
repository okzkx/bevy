//! resize 单元：吸收窗口 resize 消息、裁决"本帧整帧让路"还是"帧首按需重建"
//!（[`ResizeGate`]），以及尺寸相关资源的唯一一次 `device_wait_idle` 统一重建
//!（[`rebuild_size_dependent`]，通过 [`CoreRenderPacksBorrow::resize_all_idle`] 驱动全部核心包）。

use bevy::{prelude::*, window::WindowResized};

use crate::{
    common::error_syntax::ResultTierExt,
    render::{
        Context, CoreRenderPacksBorrow, FeatureResizeCtx, RenderFeatureHost, ResizeContext,
        MAX_FRAMES_IN_FLIGHT,
    },
};

use crate::driver::render_loop::frame_input::FrameGpuInput;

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

/// 尺寸变化 → 帧首统一重建（时机在 `acquire_index` 之前）：
/// 仅当 swapchain 确实需要重建时在入口执行**唯一 1 次** `device_wait_idle()`，
/// 随后重建交换链与深度附件，再按 [`CoreRenderPacksBorrow`] 统一清单驱动全部核心包无重复等待重建。
pub(super) fn rebuild_size_dependent(
    gpu: &mut FrameGpuInput<'_, '_>,
    mut packs: CoreRenderPacksBorrow<'_>,
    feature_host: &mut RenderFeatureHost,
) -> Result<(), BevyError> {
    let ctx: &Context = &gpu.ctx;
    if !gpu
        .swapchain
        .needs_rebuild(ctx)
        .or_warn("查询表面尺寸失败，下帧重试")?
    {
        return Ok(());
    }
    // 唯一一次全设备排空：确保在飞帧完全退出，后续全部核心包均走 `*_idle` 零重复等待。
    // # Safety: `ctx.device` 在主线程存活期内有效。
    unsafe { ctx.device.device_wait_idle() }.or_warn("resize 排空失败，下帧重试")?;
    gpu.swapchain
        .rebuild_idle(ctx)
        .or_warn("resize 后重建失败，下帧重试")?;
    let extent = gpu.swapchain.extent;

    gpu.frames
        .rebuild_depth_idle(ctx, extent)
        .or_fatal("深度附件重建失败，渲染链无法继续")?;
    let depth_images = per_slot(|s| gpu.frames.depth_image(s));
    let depth_views = per_slot(|s| gpu.frames.depth_view(s));
    let rc = ResizeContext {
        ctx,
        extent,
        depth_images: &depth_images,
        depth_views: &depth_views,
    };
    let pack_count = packs
        .resize_all_idle(&rc)
        .or_fatal("核心功能包 resize 重建失败，渲染链无法继续")?;
    let feature_rc = FeatureResizeCtx {
        ctx,
        extent,
        depth_images: &depth_images,
        depth_views: &depth_views,
    };
    let (skin_count, clothes_count) = feature_host
        .resize_all_idle(&feature_rc)
        .or_fatal("独立通道托管器 resize 重建失败，渲染链无法继续")?;

    info!(
        "[resize] 统一重建完成 {}x{}（device_wait_idle=1，{} 核心包 + {} 托管皮肤 + {} 衣服已同步重建）",
        extent.width, extent.height, pack_count, skin_count, clothes_count,
    );
    Ok(())
}

/// 逐帧槽收集（重建入参：深度 image/view）。
fn per_slot<T>(f: impl FnMut(usize) -> T) -> Vec<T> {
    (0..MAX_FRAMES_IN_FLIGHT).map(f).collect()
}
