//! 独立全屏屏幕阴影遮罩与双边空间去噪 Pass：
//! - `ScreenShadow`（CSM 主路）：读 G-buffer 法线/深度 + 5 层阴影深度数组，经硬件比较采样、
//!   世界尺度 PCSS v2、RPDB 与屏幕空间接触阴影，输出全分辨率 `R8_UNORM` `raw` 遮罩；
//! - `ScreenShadowRt`（可选实验 RT 后端）：复用 TLAS + MASK alpha test 直写同一 `raw` 遮罩；
//! - `ShadowDenoise`（High/Ultra 可选）：3×3 深度 + 法线边缘保持滤波，读 `raw` 输出 `final`。

use std::collections::HashSet;

use ash::{vk, Device};

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::{DescSet, SetLayouts};
use crate::render::core::binding::shader_abi;
use crate::render::core::binding::shader_overrides::ShaderOverrides;
use crate::render::core::device::barrier::ImageBarrier;
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::fullscreen::FullscreenPipeline;
use crate::render::core::record::fullscreen::FullscreenPass;
use crate::render::core::record::graphics::PipelineRef;
use crate::render::passes::gbuffer::gbuffer_targets::GBUFFER_SAMPLED_SET_DESC;
use crate::render::passes::ray_tracing::RAY_SCENE_SET_DESC;
use crate::render::resident::tables::bindless_texture_table::BINDLESS_TEXTURE_SET_DESC;
use crate::render::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;
use crate::render::resident::tables::instance_table::INSTANCE_SET_DESC;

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

pub(crate) static SCREEN_SHADOW_RT_PIPELINE: PipelineDesc = PipelineDesc {
    label: "screen_shadow_rt",
    shader: &shader_abi::SCREEN_SHADOW_RT,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &SHADOW_SET_DESC,
        &INSTANCE_SET_DESC,
        &BINDLESS_TEXTURE_SET_DESC,
        &RAY_SCENE_SET_DESC,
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

/// 屏幕阴影遮罩（CSM + 可选 RT 实验后端）+ 双边去噪全屏管线组。
pub struct ScreenShadowPass {
    eval: FullscreenPipeline,
    rt_eval: Option<FullscreenPipeline>,
    denoise: FullscreenPipeline,
}

impl ScreenShadowPass {
    pub fn new(ctx: &Context, layouts: &SetLayouts, ray_tracing_available: bool) -> Result<Self> {
        let eval = FullscreenPipeline::new(ctx, &SCREEN_SHADOW_PIPELINE, layouts)?;
        let rt_eval = if ray_tracing_available {
            Some(FullscreenPipeline::new(
                ctx,
                &SCREEN_SHADOW_RT_PIPELINE,
                layouts,
            )?)
        } else {
            None
        };
        let denoise = FullscreenPipeline::new(ctx, &SHADOW_DENOISE_PIPELINE, layouts)?;
        Ok(Self {
            eval,
            rt_eval,
            denoise,
        })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.eval.reload_if_affected(
            ctx,
            &SCREEN_SHADOW_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        if let Some(rt_eval) = &mut self.rt_eval {
            rt_eval.reload_if_affected(
                ctx,
                &SCREEN_SHADOW_RT_PIPELINE,
                layouts,
                overrides,
                dirty,
                rebuilt,
            )?;
        }
        self.denoise.reload_if_affected(
            ctx,
            &SHADOW_DENOISE_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )
    }

    #[must_use]
    pub(crate) fn eval_rec(&self) -> PipelineRef {
        self.eval.rec()
    }

    #[must_use]
    pub(crate) fn rt_eval_rec(&self) -> Option<PipelineRef> {
        self.rt_eval.as_ref().map(FullscreenPipeline::rec)
    }

    #[must_use]
    pub(crate) fn denoise_rec(&self) -> PipelineRef {
        self.denoise.rec()
    }
}

/// 可选 RT 太阳阴影后端的额外三份描述符集。
#[derive(Clone, Copy)]
pub struct ScreenShadowRtBindings {
    pub pipeline: PipelineRef,
    pub instance_set: DescSet,
    pub bindless_set: DescSet,
    pub ray_set: DescSet,
}

/// 一帧屏幕阴影求值（CSM 或 RT + 可选双边去噪）的录制输入。
#[derive(Clone, Copy)]
pub struct ScreenShadowDraw {
    pub eval_pipeline: PipelineRef,
    pub rt: Option<ScreenShadowRtBindings>,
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
            ImageBarrier::discard_to_color(self.raw_image, vk::PipelineStageFlags::TOP_OF_PIPE)
                .record(device, cb);

            if let Some(rt) = self.rt {
                FullscreenPass {
                    view: self.raw_view,
                    extent: self.extent,
                    clear: None,
                    pipeline: rt.pipeline,
                    sets: &[
                        self.frame_set,
                        self.gbuffer_set,
                        self.shadow_set,
                        rt.instance_set,
                        rt.bindless_set,
                        rt.ray_set,
                    ],
                }
                .record(device, cb);
            } else {
                FullscreenPass {
                    view: self.raw_view,
                    extent: self.extent,
                    clear: None,
                    pipeline: self.eval_pipeline,
                    sets: &[self.frame_set, self.gbuffer_set, self.shadow_set],
                }
                .record(device, cb);
            }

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
