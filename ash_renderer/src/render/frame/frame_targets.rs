//! 整帧核心渲染目标的显式生命周期与阶段边界布局迁移辅助。
//!
//! 集中管理 5 类核心附件在 ①～⑪ 阶段之间的布局归属，让 [`super::record_frame`] 的主干不再散落手写屏障：
//!
//! | 核心附件 | ① 进场 | ④ G-buffer 后 | `[PreLighting]` | ⑥ 合成/SSR 后 & `[PostOpaqueAtmosphere]` | ⑦ 透明后 & `[PostTransparent]` | ⑦→⑧ 边界 | ⑨ 后处理前半后 & `[PostTonemap]` | ⑪ 出场 |
//! |---|---|---|---|---|---|---|---|---|
//! | 交换链颜色 | `COLOR_ATTACHMENT` | 同左 | 同左 | 同左 | 同左 | 同左 | `COLOR_ATTACHMENT` | `PRESENT_SRC` |
//! | 主深度 | `DEPTH_STENCIL_ATTACHMENT` | `SHADER_READ_ONLY` | `SHADER_READ_ONLY` | `SHADER_READ_ONLY` | `SHADER_READ_ONLY`（透明已归还） | `SHADER_READ_ONLY` | `SHADER_READ_ONLY` | 跨帧丢弃 |
//! | G-buffer×4 | `COLOR_ATTACHMENT` | `SHADER_READ_ONLY` | `SHADER_READ_ONLY` | `SHADER_READ_ONLY` | `SHADER_READ_ONLY` | `SHADER_READ_ONLY` | `SHADER_READ_ONLY` | 跨帧丢弃 |
//! | HDR 目标 | `COLOR_ATTACHMENT` | `COLOR_ATTACHMENT` | `COLOR_ATTACHMENT` | `COLOR_ATTACHMENT` | `COLOR_ATTACHMENT` | `SHADER_READ_ONLY` | `SHADER_READ_ONLY` | 跨帧丢弃 |
//! | LDR 目标 | 随 Tonemap 进场 | — | — | — | — | — | `SHADER_READ_ONLY` | 跨帧丢弃 |
//!
//! 四类穿衣挂点（`EffectSlot`）约定：进入时必满足上表对应列布局，离开时须维持相同布局且不得留有未闭合动态渲染。

use ash::{vk, Device};

use crate::render::core::device::barrier::ImageBarrier;
use crate::render::passes::gbuffer::gbuffer_targets::GBufferTargets;
use crate::render::passes::gbuffer::GBufferFrameDraw;

/// ① 进场合批屏障：一次性把交换链颜色 + 本槽深度 + G-buffer 四色附件 + HDR 目标（共 7 张独立图像）
/// 迁入写入布局。交换链颜色依赖 acquire（`COLOR_ATTACHMENT_OUTPUT`），其余 6 张上轮已被帧槽 fence 排空。
///
/// # Safety
/// `cb` 处于录制态，7 张独立图像句柄在本帧提交完成前存活。
pub(super) unsafe fn record_frame_entry_barriers(
    device: &Device,
    cb: vk::CommandBuffer,
    swapchain_image: vk::Image,
    depth_image: vk::Image,
    gbuffer: &GBufferTargets,
    slot: usize,
) {
    let gbuffer_entries = GBufferFrameDraw::entry_barriers(gbuffer, slot);
    let entry_barriers = [
        ImageBarrier::discard_to_color(
            swapchain_image,
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
        ),
        ImageBarrier::discard_to_depth_attachment(
            depth_image,
            vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
        ),
        gbuffer_entries[0],
        gbuffer_entries[1],
        gbuffer_entries[2],
        gbuffer_entries[3],
        gbuffer_entries[4],
    ];
    // # Safety: 由调用方保证 cb 处于录制态且全部 7 张图像句柄存活。
    unsafe { ImageBarrier::record_batch(device, cb, &entry_barriers) };
}

/// ⑦→⑧ 边界：将 HDR 目标从 `COLOR_ATTACHMENT_OPTIMAL` 转为 `SHADER_READ_ONLY_OPTIMAL`，
/// 供 ⑨ 段的 Exposure / Bloom / Tonemap 采样。
///
/// # Safety
/// `cb` 处于录制态且 `hdr_image` 处于 `COLOR_ATTACHMENT_OPTIMAL`。
pub(super) unsafe fn transition_hdr_to_sampled(
    device: &Device,
    cb: vk::CommandBuffer,
    hdr_image: vk::Image,
) {
    // # Safety: 由调用方保证 cb 录制态与 hdr_image 布局前提。
    unsafe { ImageBarrier::color_to_sampled(hdr_image).record(device, cb) };
}

/// ⑪ 出场边界：将交换链颜色图从 `COLOR_ATTACHMENT_OPTIMAL` 转为 `PRESENT_SRC_KHR`。
///
/// # Safety
/// `cb` 处于录制态且交换链动态渲染已闭合。
pub(super) unsafe fn transition_swapchain_to_present(
    device: &Device,
    cb: vk::CommandBuffer,
    swapchain_image: vk::Image,
) {
    let present_barrier = ImageBarrier {
        image: swapchain_image,
        aspect: vk::ImageAspectFlags::COLOR,
        old_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        new_layout: vk::ImageLayout::PRESENT_SRC_KHR,
        src_stage: vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
        src_access: vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
        dst_stage: vk::PipelineStageFlags::BOTTOM_OF_PIPE,
        dst_access: vk::AccessFlags::empty(),
        base_mip: 0,
        level_count: 1,
        base_layer: 0,
        layer_count: 1,
    };
    // # Safety: 由调用方保证 cb 录制态与交换链图像存活。
    unsafe { present_barrier.record(device, cb) };
}
