//! 独立全屏屏幕阴影遮罩与双边空间去噪 Pass：
//! - `ScreenShadow`：读 G-buffer 法线/深度 + 5 层阴影深度数组，经硬件比较采样、世界尺度 PCSS v2、
//!   RPDB 与屏幕空间接触阴影，输出全分辨率 `R8_UNORM` `raw` 遮罩；
//! - `ShadowDenoise`（High/Ultra 可选）：3×3 深度 + 法线边缘保持滤波，读 `raw` 输出 `final`。

use ash::{vk, Device};

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::{DescSet, SetLayouts};
use crate::render::core::binding::shader_abi;
use crate::render::core::device::barrier::ImageBarrier;
use crate::render::core::pipeline::fullscreen::FullscreenPipeline;
use crate::render::core::record::fullscreen::FullscreenPass;
use crate::render::core::record::graphics::PipelineRef;
use crate::render::passes::gbuffer::gbuffer_targets::GBUFFER_SAMPLED_SET_DESC;
use crate::render::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;
use crate::render::Context;

use super::super::resources::{SHADOW_MASK_FORMAT, SHADOW_MASK_SET_DESC, SHADOW_SET_DESC};

pub(crate) static SCREEN_SHADOW_PIPELINE: PipelineDesc = PipelineDesc {
    label: "screen_shadow",
    shader: &shader_abi::SCREEN_SHADOW,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &SHADOW_SET_DESC,
    ],
    push: None,
    color_formats: &[SHADOW_MASK_FORMAT],
    depth_format: None,
};

pub(crate) static SHADOW_DENOISE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "shadow_denoise",
    shader: &shader_abi::SHADOW_DENOISE,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &SHADOW_MASK_SET_DESC,
    ],
    push: None,
    color_formats: &[SHADOW_MASK_FORMAT],
    depth_format: None,
};

/// 屏幕阴影遮罩 + 可选双边去噪两条全屏管线。
pub struct ScreenShadowPass {
    eval: FullscreenPipeline,
    denoise: FullscreenPipeline,
}

impl ScreenShadowPass {
    pub fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        let eval = FullscreenPipeline::new(ctx, &SCREEN_SHADOW_PIPELINE, layouts)?;
        let denoise = FullscreenPipeline::new(ctx, &SHADOW_DENOISE_PIPELINE, layouts)?;
        Ok(Self { eval, denoise })
    }

    #[must_use]
    pub(crate) fn eval_rec(&self) -> PipelineRef {
        self.eval.rec()
    }

    #[must_use]
    pub(crate) fn denoise_rec(&self) -> PipelineRef {
        self.denoise.rec()
    }
}

/// 一帧屏幕阴影求值（+ 可选双边去噪）的录制输入。
#[derive(Clone, Copy)]
pub struct ScreenShadowDraw {
    pub eval_pipeline: PipelineRef,
    pub denoise_pipeline: PipelineRef,
    pub frame_set: DescSet,
    pub gbuffer_set: DescSet,
    pub shadow_set: DescSet,
    pub extent: vk::Extent2D,
    pub raw_image: vk::Image,
    pub raw_view: vk::ImageView,
    pub raw_set: DescSet,
    pub final_image: vk::Image,
    pub final_view: vk::ImageView,
    pub denoise: bool,
}

impl ScreenShadowDraw {
    /// 录制 ④.65 屏幕阴影求值（`raw`）与可选 3×3 双边去噪（`final`），段末目标停在 `SHADER_READ_ONLY_OPTIMAL`。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            ImageBarrier::discard_to_color(
                self.raw_image,
                vk::PipelineStageFlags::TOP_OF_PIPE,
            )
            .record(device, cb);

            FullscreenPass {
                view: self.raw_view,
                extent: self.extent,
                clear: None,
                pipeline: self.eval_pipeline,
                sets: &[self.frame_set, self.gbuffer_set, self.shadow_set],
            }
            .record(device, cb);

            ImageBarrier {
                dst_stage: vk::PipelineStageFlags::FRAGMENT_SHADER,
                ..ImageBarrier::color_to_sampled(self.raw_image)
            }
            .record(device, cb);

            if self.denoise {
                ImageBarrier::discard_to_color(
                    self.final_image,
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                )
                .record(device, cb);

                FullscreenPass {
                    view: self.final_view,
                    extent: self.extent,
                    clear: None,
                    pipeline: self.denoise_pipeline,
                    sets: &[self.frame_set, self.gbuffer_set, self.raw_set],
                }
                .record(device, cb);

                ImageBarrier {
                    dst_stage: vk::PipelineStageFlags::FRAGMENT_SHADER,
                    ..ImageBarrier::color_to_sampled(self.final_image)
                }
                .record(device, cb);
            }
        }
    }
}
