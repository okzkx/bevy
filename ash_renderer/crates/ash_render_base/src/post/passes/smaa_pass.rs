//! SMAA 三段全屏录制束（edge → blend 与 neighborhood 终点）。

use ash::{vk, Device};

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::record::fullscreen::{
    record_fullscreen_open, record_fullscreen_sampled, FullscreenPass,
};
use ash_render_core::core::record::graphics::PipelineRef;

/// 一帧 edge/blend 两 pass 的录制输入（SMAA 开 = Some）。
#[derive(Clone, Copy)]
pub(crate) struct SmaaEdgeBlendDraw {
    pub edge: PipelineRef,
    pub blend: PipelineRef,
    pub edge_set: DescSet,
    pub blend_set: DescSet,
    pub edges_view: vk::ImageView,
    pub edges_image: vk::Image,
    pub blend_view: vk::ImageView,
    pub blend_image: vk::Image,
    pub extent: vk::Extent2D,
}

impl SmaaEdgeBlendDraw {
    /// 录制 edge（清零防非边缘 discard 鬼影）→ blend 两 pass。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            for (target, target_view, pipeline, set, clear) in [
                (
                    self.edges_image,
                    self.edges_view,
                    self.edge,
                    self.edge_set,
                    Some([0.0, 0.0, 0.0, 0.0]),
                ),
                (
                    self.blend_image,
                    self.blend_view,
                    self.blend,
                    self.blend_set,
                    None,
                ),
            ] {
                record_fullscreen_sampled(
                    device,
                    cb,
                    target,
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                    &FullscreenPass {
                        view: target_view,
                        extent: self.extent,
                        clear,
                        pipeline,
                        sets: &[set],
                    },
                );
            }
        }
    }
}

/// neighborhood 终点 pass 的录制输入（恒 Some）。
#[derive(Clone, Copy)]
pub(crate) struct SmaaNbDraw {
    pub nb: PipelineRef,
    pub nb_set: DescSet,
    pub ldr_view: vk::ImageView,
    pub ldr_image: vk::Image,
    pub ldr_extent: vk::Extent2D,
}

impl SmaaNbDraw {
    /// 录制 neighborhood 混合（终点）：LDR + blend → swapchain（SMAA 关时 shader 内直通）。
    /// 开渲染不关——UI 在同一次渲染里接着画，`cmd_end_rendering` 由调用方或闭环包装负责。
    pub(crate) fn record(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        swapchain_view: vk::ImageView,
        extent: vk::Extent2D,
    ) {
        unsafe {
            record_fullscreen_open(
                device,
                cb,
                &FullscreenPass {
                    view: swapchain_view,
                    extent,
                    clear: None,
                    pipeline: self.nb,
                    sets: &[self.nb_set],
                },
            );
        }
    }
}
