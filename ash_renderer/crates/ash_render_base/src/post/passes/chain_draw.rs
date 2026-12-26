//! 后链整帧录制束（[`PostChainDraw`]）：Exposure → Bloom → Tonemap → ColorScope → SMAA。

use ash::{vk, Device};

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::device::barrier::ImageBarrier;
use ash_render_core::core::record::fullscreen::{record_fullscreen_sampled, FullscreenPass};
use ash_render_core::core::record::graphics::PipelineRef;

use super::bloom_pass::BloomFrameDraw;
use super::color_scope_pass::ColorScopeDraw;
use super::exposure_pass::ExposureDraw;
use super::smaa_pass::{SmaaEdgeBlendDraw, SmaaNbDraw};

/// 后链录制输入（由 [`super::super::PostGpu::prepare`] 组装，`record_frame` 消费）。
pub struct PostChainDraw {
    pub(crate) tonemap: PipelineRef,
    pub(crate) bloom_params_set: DescSet,
    pub(crate) exposure_state_set: DescSet,
    pub(crate) grading_set: DescSet,
    pub(crate) exposure: Option<ExposureDraw>,
    pub(crate) bloom: Option<BloomFrameDraw>,
    /// Bloom 关闭且 `up[0]` 仍处 `UNDEFINED` 时，首帧补一次轻屏障迁至只读布局。
    pub(crate) bloom_up0_init: Option<vk::Image>,
    pub(crate) smaa_edge_blend: Option<SmaaEdgeBlendDraw>,
    /// SMAA 关闭且 `blends[slot]` 仍处 `UNDEFINED` 时，首帧补一次轻屏障迁至只读布局。
    pub(crate) smaa_blend_init: Option<vk::Image>,
    pub(crate) smaa_nb: SmaaNbDraw,
    pub(crate) color_scope: Option<ColorScopeDraw>,
}

impl PostChainDraw {
    /// 本帧是否安排了自动曝光 dispatch（供 `submit_stage` 在 `on_submitted` 发布提交槽）。
    #[must_use]
    pub fn has_exposure(&self) -> bool {
        self.exposure.is_some()
    }

    /// 本帧是否安排了颜色校验采样与异步回读拷贝。
    #[must_use]
    pub fn has_color_scope(&self) -> bool {
        self.color_scope.is_some()
    }

    /// 返回本帧槽 LDR 目标句柄（供扩展层在 `AfterPostLdr` 边界消费）。
    #[must_use]
    pub fn ldr_handles(&self) -> (vk::Image, vk::ImageView) {
        (self.smaa_nb.ldr_image, self.smaa_nb.ldr_view)
    }

    /// 本帧曝光只读状态集（发布到 `FrameBlackboard.feature.exposure_set` 供下游通道消费）。
    #[must_use]
    pub fn exposure_state_set(&self) -> DescSet {
        self.exposure_state_set
    }

    /// 本帧 Bloom 泛光参数与输出采样集（发布到 `FrameBlackboard.feature.bloom_set` 供下游通道消费）。
    #[must_use]
    pub fn bloom_params_set(&self) -> DescSet {
        self.bloom_params_set
    }

    /// 录制后链前半：Exposure → Bloom → Tonemap → ColorScope，结束后 LDR 停在 `SHADER_READ_ONLY_OPTIMAL`。
    pub fn record_to_ldr(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        frame_set: DescSet,
        gbuffer_sampled: DescSet,
    ) {
        if let Some(exposure) = &self.exposure {
            exposure.record(device, cb);
        }

        if let Some(bloom) = &self.bloom {
            bloom.record(device, cb);
        } else if let Some(up0) = self.bloom_up0_init {
            // Bloom 关闭但 tonemap/color_scope 仍绑定 `up[0]`，首帧将其从 UNDEFINED 迁至只读布局。
            unsafe {
                ImageBarrier::transition(
                    up0,
                    vk::ImageAspectFlags::COLOR,
                    (
                        vk::ImageLayout::UNDEFINED,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    ),
                    (
                        vk::PipelineStageFlags::TOP_OF_PIPE,
                        vk::PipelineStageFlags::FRAGMENT_SHADER
                            | vk::PipelineStageFlags::COMPUTE_SHADER,
                    ),
                    (vk::AccessFlags::empty(), vk::AccessFlags::SHADER_READ),
                )
                .record(device, cb);
            }
        }

        // Tonemap：LDR SRGB 目标在 ROP 写出时自动编码，进场 discard→COLOR，出场 →SHADER_READ_ONLY。
        unsafe {
            record_fullscreen_sampled(
                device,
                cb,
                self.smaa_nb.ldr_image,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                &FullscreenPass {
                    view: self.smaa_nb.ldr_view,
                    extent: self.smaa_nb.ldr_extent,
                    clear: None,
                    pipeline: self.tonemap,
                    sets: &[
                        frame_set,
                        gbuffer_sampled,
                        self.bloom_params_set,
                        self.exposure_state_set,
                        self.grading_set,
                    ],
                },
            );
        }

        // 颜色校验采样：读取只读 HDR/Bloom/LDR 并异步拷入主机回读环，不改画面。
        if let Some(scope) = &self.color_scope {
            scope.record(device, cb);
        }
    }

    /// 录制 SMAA（位于 `AfterPostLdr` 之后，消费最终 LDR）与呈现出口叠画闭环。
    pub fn record_neighborhood_with(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        swapchain_view: vk::ImageView,
        extent: vk::Extent2D,
        overlay: impl FnOnce(),
    ) {
        if let Some(smaa) = &self.smaa_edge_blend {
            smaa.record(device, cb);
        } else if let Some(blend) = self.smaa_blend_init {
            // SMAA 关闭但 neighborhood 描述符集仍绑定 `blends[slot]`，首帧迁离 UNDEFINED。
            unsafe {
                ImageBarrier::transition(
                    blend,
                    vk::ImageAspectFlags::COLOR,
                    (
                        vk::ImageLayout::UNDEFINED,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    ),
                    (
                        vk::PipelineStageFlags::TOP_OF_PIPE,
                        vk::PipelineStageFlags::FRAGMENT_SHADER,
                    ),
                    (vk::AccessFlags::empty(), vk::AccessFlags::SHADER_READ),
                )
                .record(device, cb);
            }
        }
        self.smaa_nb.record(device, cb, swapchain_view, extent);
        overlay();
        unsafe {
            device.cmd_end_rendering(cb);
        }
    }
}
