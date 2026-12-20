//! 独立全屏屏幕阴影遮罩与双边空间去噪 Pass：
//! - `ScreenShadow`（CSM 主路）：读 G-buffer 法线/深度 + 5 层阴影深度数组，经硬件比较采样、
//!   世界尺度 PCSS v2、RPDB 与屏幕空间接触阴影，输出全分辨率 `R8_UNORM` `raw` 遮罩；
//! - `ScreenShadowRt`（可选实验 RT 后端）：复用 TLAS + MASK alpha test 直写同一 `raw` 遮罩；
//! - `ShadowDenoiseH / V`（Medium+ 与 RT 软影复用）：两遍分离式 9-tap 几何平面法线引导双边去噪，
//!   `raw → final（水平）→ raw（垂直）` 零额外显存压平蓝噪声并锁死几何锐边。

use ash::{vk, Device};

use ash_render_core::error::Result;
use ash_render_core::core::binding::pipeline_layout::PipelineDesc;
use ash_render_core::core::binding::set_layout::{DescSet, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::barrier::ImageBarrier;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::fullscreen::FullscreenPipeline;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::core::record::fullscreen::FullscreenPass;
use ash_render_core::core::record::graphics::PipelineRef;
use ash_render_core::core::binding::shared_layouts::{GBUFFER_SAMPLED_SET_DESC, RAY_SCENE_SET_DESC};
use ash_render_core::resident::tables::bindless_texture_table::BINDLESS_TEXTURE_SET_DESC;
use ash_render_core::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;
use ash_render_core::resident::tables::instance_table::INSTANCE_SET_DESC;

use super::super::resources::{SHADOW_MASK_FORMAT, SHADOW_MASK_SET_DESC, SHADOW_SET_DESC};

pub(crate) static SCREEN_SHADOW_PIPELINE: PipelineDesc = PipelineDesc {
    label: "screen_shadow",
    shader: "screen_shadow",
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
    shader: "screen_shadow_rt",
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

pub(crate) static SHADOW_DENOISE_H_PIPELINE: PipelineDesc = PipelineDesc {
    label: "shadow_denoise_h",
    shader: "shadow_denoise",
    entries: &[c"vs_main", c"fs_denoise_h"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &SHADOW_MASK_SET_DESC,
    ],
    push: None,
    color_formats: &[SHADOW_MASK_FORMAT],
    depth_format: None,
};

pub(crate) static SHADOW_DENOISE_V_PIPELINE: PipelineDesc = PipelineDesc {
    label: "shadow_denoise_v",
    shader: "shadow_denoise",
    entries: &[c"vs_main", c"fs_denoise_v"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &SHADOW_MASK_SET_DESC,
    ],
    push: None,
    color_formats: &[SHADOW_MASK_FORMAT],
    depth_format: None,
};

/// 屏幕阴影遮罩（CSM + 可选 RT 实验后端）+ 两遍分离式双边去噪全屏管线组。
pub struct ScreenShadowPass {
    eval: FullscreenPipeline,
    rt_eval: Option<FullscreenPipeline>,
    denoise_h: FullscreenPipeline,
    denoise_v: FullscreenPipeline,
}

impl ScreenShadowPass {
    pub fn new(
        ctx: &Context,
        layouts: &SetLayouts,
        shaders: &ShaderLibrary,
        ray_tracing_available: bool,
    ) -> Result<Self> {
        let eval = FullscreenPipeline::new(ctx, &SCREEN_SHADOW_PIPELINE, layouts, shaders)?;
        let rt_eval = if ray_tracing_available {
            Some(FullscreenPipeline::new(
                ctx,
                &SCREEN_SHADOW_RT_PIPELINE,
                layouts,
                shaders,
            )?)
        } else {
            None
        };
        let denoise_h = FullscreenPipeline::new(ctx, &SHADOW_DENOISE_H_PIPELINE, layouts, shaders)?;
        let denoise_v = FullscreenPipeline::new(ctx, &SHADOW_DENOISE_V_PIPELINE, layouts, shaders)?;
        Ok(Self {
            eval,
            rt_eval,
            denoise_h,
            denoise_v,
        })
    }

    pub(crate) fn reload_if_affected(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        r.fullscreen(&mut self.eval, &SCREEN_SHADOW_PIPELINE)?;
        r.opt_fullscreen(&mut self.rt_eval, &SCREEN_SHADOW_RT_PIPELINE)?;
        r.fullscreen(&mut self.denoise_h, &SHADOW_DENOISE_H_PIPELINE)?;
        r.fullscreen(&mut self.denoise_v, &SHADOW_DENOISE_V_PIPELINE)?;
        Ok(())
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
    pub(crate) fn denoise_h_rec(&self) -> PipelineRef {
        self.denoise_h.rec()
    }

    #[must_use]
    pub(crate) fn denoise_v_rec(&self) -> PipelineRef {
        self.denoise_v.rec()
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

/// 一帧屏幕阴影求值（CSM 或 RT + 两遍分离式双边去噪）的录制输入。
#[derive(Clone, Copy)]
pub struct ScreenShadowDraw {
    pub eval_pipeline: PipelineRef,
    pub rt: Option<ScreenShadowRtBindings>,
    pub denoise_h_pipeline: PipelineRef,
    pub denoise_v_pipeline: PipelineRef,
    pub frame_set: DescSet,
    pub gbuffer_set: DescSet,
    pub shadow_set: DescSet,
    pub extent: vk::Extent2D,
    pub raw_image: vk::Image,
    pub raw_view: vk::ImageView,
    pub raw_set: DescSet,
    pub final_image: vk::Image,
    pub final_view: vk::ImageView,
    pub final_set: DescSet,
    pub denoise: bool,
}

impl ScreenShadowDraw {
    /// 录制 ④.65 屏幕阴影求值（`raw`）与可选两遍分离式双边去噪（`raw → final → raw`），
    /// 段末最终可读目标恒停在 `raw_image` 的 `SHADER_READ_ONLY_OPTIMAL`。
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
                // Pass 1（水平）：读 raw_set → 写 final_image
                ImageBarrier::discard_to_color(
                    self.final_image,
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                )
                .record(device, cb);

                FullscreenPass {
                    view: self.final_view,
                    extent: self.extent,
                    clear: None,
                    pipeline: self.denoise_h_pipeline,
                    sets: &[self.frame_set, self.gbuffer_set, self.raw_set],
                }
                .record(device, cb);

                ImageBarrier {
                    dst_stage: vk::PipelineStageFlags::FRAGMENT_SHADER,
                    ..ImageBarrier::color_to_sampled(self.final_image)
                }
                .record(device, cb);

                // Pass 2（垂直）：严格等 Pass 1 片元读完 raw_image 后再写回 raw_image（零 WAR 冒险、零额外显存）
                ImageBarrier::discard_to_color(
                    self.raw_image,
                    vk::PipelineStageFlags::FRAGMENT_SHADER,
                )
                .record(device, cb);

                FullscreenPass {
                    view: self.raw_view,
                    extent: self.extent,
                    clear: None,
                    pipeline: self.denoise_v_pipeline,
                    sets: &[self.frame_set, self.gbuffer_set, self.final_set],
                }
                .record(device, cb);

                ImageBarrier {
                    dst_stage: vk::PipelineStageFlags::FRAGMENT_SHADER,
                    ..ImageBarrier::color_to_sampled(self.raw_image)
                }
                .record(device, cb);
            }
        }
    }
}
