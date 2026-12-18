//! 屏幕空间反射四条管线（HDR 拷贝、半分辨率步进、时域解析、全分辨率合成）的配方与封装。

use std::collections::HashSet;

use ash::vk;

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::SetLayouts;
use crate::render::core::binding::shader_library::ShaderLibrary;
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::compute::ComputePipeline;
use crate::render::core::pipeline::fullscreen::FullscreenPipeline;
use crate::render::core::record::compute::ComputeHandles;
use crate::render::core::record::graphics::PipelineRef;
use crate::render::core::target::color::HDR_FORMAT;
use crate::render::passes::gbuffer::gbuffer_targets::GBUFFER_SAMPLED_SET_DESC;
use crate::render::passes::gi::resources::SCGI_SAMPLE_SET_DESC;
use crate::render::passes::ibl::IBL_SET_DESC;
use crate::render::passes::ssao::SSAO_SAMPLE_SET_DESC;
use crate::render::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;

use super::targets::{MARCH_SET_DESC, REFLECTION_SAMPLE_SET_DESC, RESOLVE_SET_DESC};

const COMPUTE: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;

/// 步进与解析 compute 共用的 push 字节数（与 shader `PushSsr` 逐字节对应）：
/// 0..24 = 4×u32 尺寸 + u32 步数 + u32 填充；
/// 24..44 = 5×f32 参数（max_t/thickness/roughness_cutoff/edge_fade/intensity）；
/// 44..48 = u32 填充；
/// 48..112 = prev_view_proj（mat4x4）；
/// 112..120 = jitter（vec2）；
/// 120..124 = temporal_weight（0 = 时域关闭）；
/// 124..128 = u32 填充。
pub(crate) const SSR_PUSH_BYTES: usize = 128;

/// HDR 拷贝管线配方：G-buffer 采样集（b2 = HDR 中间目标、b4 = 采样器）。
pub(crate) static REFLECTION_COPY_PIPELINE: PipelineDesc = PipelineDesc {
    label: "reflection_copy",
    shader: "reflection_copy",
    entries: &[c"vs_main", c"fs_main"],
    sets: &[&GBUFFER_SAMPLED_SET_DESC],
    push: None,
    color_formats: &[HDR_FORMAT],
    depth_format: None,
};

/// 半分辨率世界空间步进：读 G-buffer 与 HDR，写「原始反射图 + 命中面键」。
pub(crate) static SSR_PIPELINE: PipelineDesc = PipelineDesc {
    label: "ssr",
    shader: "ssr",
    entries: &[c"cs_main"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &MARCH_SET_DESC,
    ],
    push: Some(PushRange {
        stages: COMPUTE,
        size: SSR_PUSH_BYTES as u32,
    }),
    color_formats: &[],
    depth_format: None,
};

/// 半分辨率解析：邻域夹取 + 时域累积，写最终反射图与历史视距。
pub(crate) static SSR_RESOLVE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "ssr_resolve",
    shader: "ssr_resolve",
    entries: &[c"cs_main"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &RESOLVE_SET_DESC,
    ],
    push: Some(PushRange {
        stages: COMPUTE,
        size: SSR_PUSH_BYTES as u32,
    }),
    color_formats: &[],
    depth_format: None,
};

/// 反射合成全屏管线：帧 UBO、G-buffer 采样集、IBL 集、反射采样集、SCGI 辐照度、SSAO 全分辨率 AO。
pub(crate) static REFLECTION_COMPOSITE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "reflection_composite",
    shader: "reflection_composite",
    entries: &[c"vs_main", c"fs_main"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &IBL_SET_DESC,
        &REFLECTION_SAMPLE_SET_DESC,
        &SCGI_SAMPLE_SET_DESC,
        &SSAO_SAMPLE_SET_DESC,
    ],
    push: None,
    color_formats: &[HDR_FORMAT],
    depth_format: None,
};

/// 屏幕空间反射全部四条管线（进程级，由 `ReflectionGpu` 持有，先于 `targets` 销毁）。
pub(crate) struct ReflectionPipelines {
    copy: FullscreenPipeline,
    march: ComputePipeline,
    resolve: ComputePipeline,
    composite: FullscreenPipeline,
}

impl ReflectionPipelines {
    /// # Errors
    /// 任一管线配方对账失败或创建失败。
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        Ok(Self {
            copy: FullscreenPipeline::new(ctx, &REFLECTION_COPY_PIPELINE, layouts, shaders)?,
            march: ComputePipeline::new(ctx, &SSR_PIPELINE, layouts, shaders)?,
            resolve: ComputePipeline::new(ctx, &SSR_RESOLVE_PIPELINE, layouts, shaders)?,
            composite: FullscreenPipeline::new(
                ctx,
                &REFLECTION_COMPOSITE_PIPELINE,
                layouts,
                shaders,
            )?,
        })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        shaders: &ShaderLibrary,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.copy.reload_if_affected(
            ctx,
            &REFLECTION_COPY_PIPELINE,
            layouts,
            shaders,
            dirty,
            rebuilt,
        )?;
        self.march
            .reload_if_affected(ctx, &SSR_PIPELINE, layouts, shaders, dirty, rebuilt)?;
        self.resolve.reload_if_affected(
            ctx,
            &SSR_RESOLVE_PIPELINE,
            layouts,
            shaders,
            dirty,
            rebuilt,
        )?;
        self.composite.reload_if_affected(
            ctx,
            &REFLECTION_COMPOSITE_PIPELINE,
            layouts,
            shaders,
            dirty,
            rebuilt,
        )
    }

    #[must_use]
    pub(crate) fn copy_rec(&self) -> PipelineRef {
        self.copy.rec()
    }

    #[must_use]
    pub(crate) fn march(&self) -> ComputeHandles {
        self.march.handles()
    }

    #[must_use]
    pub(crate) fn resolve(&self) -> ComputeHandles {
        self.resolve.handles()
    }

    #[must_use]
    pub(crate) fn composite_rec(&self) -> PipelineRef {
        self.composite.rec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reflection_composite_binds_scgi_and_ssao_for_indoor_specular_deduction() {
        assert_eq!(REFLECTION_COMPOSITE_PIPELINE.sets.len(), 6);
        assert!(std::ptr::eq(
            REFLECTION_COMPOSITE_PIPELINE.sets[4],
            &SCGI_SAMPLE_SET_DESC
        ));
        assert!(std::ptr::eq(
            REFLECTION_COMPOSITE_PIPELINE.sets[5],
            &SSAO_SAMPLE_SET_DESC
        ));
        let shaders = ShaderLibrary::repo_test_library();
        assert!(REFLECTION_COMPOSITE_PIPELINE.check(shaders).is_ok());
    }
}
