//! ⑦ Bloom 降/升采样链录制束。

use ash::{vk, Device};

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::record::fullscreen::{record_fullscreen_sampled, FullscreenPass};
use ash_render_core::core::record::graphics::PipelineRef;

use super::super::config::BLOOM_LEVELS;

/// 一帧 Bloom 链录制输入。
#[derive(Clone, Copy)]
pub(crate) struct BloomFrameDraw {
    pub prefilter: PipelineRef,
    pub down: PipelineRef,
    pub up: PipelineRef,
    pub gbuffer_set: DescSet,
    pub down_sets: [DescSet; BLOOM_LEVELS - 1],
    pub up_sets: [DescSet; BLOOM_LEVELS - 1],
    pub images_down: [vk::Image; BLOOM_LEVELS],
    pub images_up: [vk::Image; BLOOM_LEVELS - 1],
    pub views_down: [vk::ImageView; BLOOM_LEVELS],
    pub views_up: [vk::ImageView; BLOOM_LEVELS - 1],
    pub extents: [vk::Extent2D; BLOOM_LEVELS],
}

impl BloomFrameDraw {
    /// 录制 Bloom 链：prefilter → 逐级 down → 逐级 up。
    ///
    /// 进场 WAR 同时等待上一帧片元（tonemap）与 compute（color_scope）采样读完。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            let prefilter = (
                self.images_down[0],
                self.views_down[0],
                self.extents[0],
                self.prefilter,
                self.gbuffer_set,
            );
            let downs = (1..BLOOM_LEVELS).map(|i| {
                (
                    self.images_down[i],
                    self.views_down[i],
                    self.extents[i],
                    self.down,
                    self.down_sets[i - 1],
                )
            });
            let ups = (0..BLOOM_LEVELS - 1).rev().map(|i| {
                (
                    self.images_up[i],
                    self.views_up[i],
                    self.extents[i],
                    self.up,
                    self.up_sets[i],
                )
            });
            for (target, target_view, target_extent, pipeline, set) in
                std::iter::once(prefilter).chain(downs).chain(ups)
            {
                record_fullscreen_sampled(
                    device,
                    cb,
                    target,
                    vk::PipelineStageFlags::FRAGMENT_SHADER
                        | vk::PipelineStageFlags::COMPUTE_SHADER,
                    &FullscreenPass {
                        view: target_view,
                        extent: target_extent,
                        clear: None,
                        pipeline,
                        sets: &[set],
                    },
                );
            }
        }
    }
}
