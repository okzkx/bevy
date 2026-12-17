//! 表面缓存全部 16 条管线配方、体素线框图形管线与 [`GiPipelines`] 聚合容器。

use std::collections::HashSet;

use ash::vk;

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::{stages, SetLayouts};
use crate::render::core::binding::shader_abi;
use crate::render::core::binding::shader_overrides::ShaderOverrides;
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::compute::ComputePipeline;
use crate::render::core::pipeline::fullscreen::FullscreenPipeline;
use crate::render::core::pipeline::graphics::{create_graphics_pipeline, PipelineHandle};
use crate::render::core::record::compute::ComputeHandles;
use crate::render::core::record::graphics::PipelineRef;
use crate::render::passes::gbuffer::gbuffer_targets::GBUFFER_SAMPLED_SET_DESC;
use crate::render::passes::gi::passes::{
    GI_ALLOC_PUSH_SIZE, GI_DENOISE_PUSH_SIZE, GI_EMISSIVE_PLAN_PUSH_SIZE,
    GI_LIGHT_SAMPLING_PUSH_SIZE, GI_SCREEN_GATHER_PUSH_SIZE, GI_SCREEN_GUIDE_PUSH_SIZE,
    GI_SCREEN_TEMPORAL_PUSH_SIZE, GI_SPATIAL_FILTER_PUSH_SIZE, GI_TEMPORAL_FILTER_PUSH_SIZE,
    GI_UPSAMPLE_PUSH_SIZE, GI_VIEW_PUSH_SIZE, VOXEL_WIRE_PUSH_SIZE,
};
use crate::render::passes::ibl::IBL_SET_DESC;
use crate::render::passes::post::smaa::LDR_FORMAT;
use crate::render::passes::ray_tracing::RAY_SCENE_SET_DESC;
use crate::render::resident::tables::bindless_texture_table::BINDLESS_TEXTURE_SET_DESC;
use crate::render::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;
use crate::render::resident::tables::instance_table::INSTANCE_SET_DESC;

use super::table_schema::GI_SET_DESC;
use super::targets::{SCGI_SAMPLE_SET_DESC, SCGI_TARGET_SET_DESC};

const COMPUTE: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;
const VERT_FRAG: vk::ShaderStageFlags =
    stages(&[vk::ShaderStageFlags::VERTEX, vk::ShaderStageFlags::FRAGMENT]);

const fn compute_desc(
    label: &'static str,
    shader: &'static shader_abi::Shader,
    sets: &'static [&'static crate::render::core::binding::set_layout::SetLayoutDesc],
    push_size: u32,
) -> PipelineDesc {
    compute_entry_desc(label, shader, &[c"cs_main"], sets, push_size)
}

const fn compute_entry_desc(
    label: &'static str,
    shader: &'static shader_abi::Shader,
    entries: &'static [&'static std::ffi::CStr],
    sets: &'static [&'static crate::render::core::binding::set_layout::SetLayoutDesc],
    push_size: u32,
) -> PipelineDesc {
    PipelineDesc {
        label,
        shader,
        entries,
        sets,
        push: if push_size > 0 {
            Some(PushRange {
                stages: COMPUTE,
                size: push_size,
            })
        } else {
            None
        },
        color_formats: &[],
        depth_format: None,
    }
}

pub(crate) static SCROLLING_PIPELINE: PipelineDesc =
    compute_desc("gi_scrolling", &shader_abi::SCROLLING, &[&GI_SET_DESC], 0);
pub(crate) static EVICTION_PIPELINE: PipelineDesc =
    compute_desc("gi_eviction", &shader_abi::EVICTION, &[&GI_SET_DESC], 0);
pub(crate) static DEFRAG_PIPELINE: PipelineDesc =
    compute_desc("gi_defrag", &shader_abi::DEFRAG, &[&GI_SET_DESC], 0);

pub(crate) static PATCH_ALLOC_PIPELINE: PipelineDesc = compute_desc(
    "gi_patch_alloc",
    &shader_abi::PATCH_ALLOC,
    &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &IBL_SET_DESC,
        &GI_SET_DESC,
        &SCGI_TARGET_SET_DESC,
    ],
    GI_ALLOC_PUSH_SIZE,
);

pub(crate) static EMISSIVE_PLAN_PIPELINE: PipelineDesc = compute_desc(
    "gi_emissive_plan",
    &shader_abi::EMISSIVE_PLAN,
    &[&GI_SET_DESC, &INSTANCE_SET_DESC],
    GI_EMISSIVE_PLAN_PUSH_SIZE,
);

pub(crate) static EMISSIVE_BUILD_PIPELINE: PipelineDesc = compute_desc(
    "gi_emissive_build",
    &shader_abi::EMISSIVE_BUILD,
    &[
        &GI_SET_DESC,
        &INSTANCE_SET_DESC,
        &RAY_SCENE_SET_DESC,
        &BINDLESS_TEXTURE_SET_DESC,
    ],
    0,
);

pub(crate) static EMISSIVE_CDF_BLOCK_SCAN_PIPELINE: PipelineDesc = compute_entry_desc(
    "gi_emissive_cdf_block_scan",
    &shader_abi::EMISSIVE_CDF,
    &[c"cs_block_scan"],
    &[&GI_SET_DESC],
    0,
);

pub(crate) static EMISSIVE_CDF_SCAN_BLOCKS_PIPELINE: PipelineDesc = compute_entry_desc(
    "gi_emissive_cdf_scan_blocks",
    &shader_abi::EMISSIVE_CDF,
    &[c"cs_scan_blocks"],
    &[&GI_SET_DESC],
    0,
);

pub(crate) static EMISSIVE_CDF_ADD_BLOCKS_PIPELINE: PipelineDesc = compute_entry_desc(
    "gi_emissive_cdf_add_blocks",
    &shader_abi::EMISSIVE_CDF,
    &[c"cs_add_blocks"],
    &[&GI_SET_DESC],
    0,
);

pub(crate) static LIGHT_SAMPLING_PIPELINE: PipelineDesc = compute_desc(
    "gi_light_sampling",
    &shader_abi::LIGHT_SAMPLING,
    &[
        &GI_SET_DESC,
        &INSTANCE_SET_DESC,
        &RAY_SCENE_SET_DESC,
        &BINDLESS_TEXTURE_SET_DESC,
    ],
    GI_LIGHT_SAMPLING_PUSH_SIZE,
);

pub(crate) static ESTIMATION_PIPELINE: PipelineDesc = compute_desc(
    "gi_estimation",
    &shader_abi::ESTIMATION,
    &[
        &FRAME_UNIFORM_SET_DESC,
        &GI_SET_DESC,
        &INSTANCE_SET_DESC,
        &RAY_SCENE_SET_DESC,
        &IBL_SET_DESC,
        &BINDLESS_TEXTURE_SET_DESC,
    ],
    0,
);

pub(crate) static BOUNCE_ALLOC_PIPELINE: PipelineDesc = compute_desc(
    "gi_bounce_alloc",
    &shader_abi::BOUNCE_ALLOC,
    &[&GI_SET_DESC],
    0,
);

pub(crate) static SPATIAL_FILTER_PIPELINE: PipelineDesc = compute_desc(
    "gi_spatial_filter",
    &shader_abi::SPATIAL_FILTER,
    &[&FRAME_UNIFORM_SET_DESC, &GI_SET_DESC],
    GI_SPATIAL_FILTER_PUSH_SIZE,
);

pub(crate) static TEMPORAL_FILTER_PIPELINE: PipelineDesc = compute_desc(
    "gi_temporal_filter",
    &shader_abi::TEMPORAL_FILTER,
    &[&FRAME_UNIFORM_SET_DESC, &GI_SET_DESC],
    GI_TEMPORAL_FILTER_PUSH_SIZE,
);

pub(crate) static SCREEN_GUIDE_PIPELINE: PipelineDesc = compute_desc(
    "gi_screen_guide",
    &shader_abi::SCREEN_GUIDE,
    &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &SCGI_TARGET_SET_DESC,
    ],
    GI_SCREEN_GUIDE_PUSH_SIZE,
);

pub(crate) static SCREEN_GATHER_PIPELINE: PipelineDesc = compute_desc(
    "gi_screen_gather",
    &shader_abi::SCREEN_GATHER,
    &[&FRAME_UNIFORM_SET_DESC, &GI_SET_DESC, &SCGI_TARGET_SET_DESC],
    GI_SCREEN_GATHER_PUSH_SIZE,
);

pub(crate) static SCREEN_TEMPORAL_PIPELINE: PipelineDesc = compute_desc(
    "gi_screen_temporal",
    &shader_abi::SCREEN_TEMPORAL,
    &[&FRAME_UNIFORM_SET_DESC, &GI_SET_DESC, &SCGI_TARGET_SET_DESC],
    GI_SCREEN_TEMPORAL_PUSH_SIZE,
);

pub(crate) static DENOISE_PIPELINE: PipelineDesc = compute_desc(
    "gi_denoise",
    &shader_abi::DENOISE,
    &[&FRAME_UNIFORM_SET_DESC, &SCGI_TARGET_SET_DESC],
    GI_DENOISE_PUSH_SIZE,
);

pub(crate) static UPSAMPLE_PIPELINE: PipelineDesc = compute_desc(
    "gi_upsample",
    &shader_abi::UPSAMPLE,
    &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &SCGI_TARGET_SET_DESC,
    ],
    GI_UPSAMPLE_PUSH_SIZE,
);

pub(crate) static PATCH_VIEW_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_patch_view",
    shader: &shader_abi::PATCH_VIEW,
    entries: &[c"vs_main", c"fs_cover"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &GI_SET_DESC,
        &SCGI_SAMPLE_SET_DESC,
    ],
    push: Some(PushRange {
        stages: VERT_FRAG,
        size: GI_VIEW_PUSH_SIZE,
    }),
    color_formats: &[LDR_FORMAT],
    depth_format: None,
};

pub(crate) static PATCH_MARKER_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_patch_marker",
    shader: &shader_abi::PATCH_VIEW,
    entries: &[c"vs_marker", c"fs_marker"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &GI_SET_DESC,
    ],
    push: Some(PushRange {
        stages: VERT_FRAG,
        size: GI_VIEW_PUSH_SIZE,
    }),
    color_formats: &[LDR_FORMAT],
    depth_format: None,
};

pub(crate) static VOXEL_WIRE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_voxel_wire",
    shader: &shader_abi::VOXEL_WIRE,
    entries: &[c"vs_wire", c"fs_wire"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &GI_SET_DESC,
    ],
    push: Some(PushRange {
        stages: VERT_FRAG,
        size: VOXEL_WIRE_PUSH_SIZE,
    }),
    color_formats: &[LDR_FORMAT],
    depth_format: None,
};

/// 体素线框图形管线（LINE_LIST + alpha 混合 + 人工深度测试）。
pub struct VoxelWirePipeline {
    handle: PipelineHandle,
}

impl VoxelWirePipeline {
    pub fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        Self::new_with(ctx, layouts, &ShaderOverrides::default())
    }

    pub(crate) fn new_with(
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
    ) -> Result<Self> {
        VOXEL_WIRE_PIPELINE.build_with(
            ctx,
            layouts,
            overrides.resolve(VOXEL_WIRE_PIPELINE.shader),
            |layout, stages| unsafe { Self::create_pipeline(ctx, layout, stages) },
        )
    }

    /// 创建体素线框图形管线。
    ///
    /// # Safety
    /// 调用方须保证 `layout` 与 `stages` 中的着色器模块在调用期间有效。
    unsafe fn create_pipeline(
        ctx: &Context,
        layout: vk::PipelineLayout,
        stages: &[vk::PipelineShaderStageCreateInfo<'_>],
    ) -> Result<Self> {
        let device = &ctx.device;
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::LINE_LIST);
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default();
        let blend_attachment = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let color_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_attachment);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic_info =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let mut rendering_info = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(VOXEL_WIRE_PIPELINE.color_formats)
            .depth_attachment_format(vk::Format::UNDEFINED);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport_state)
            .rasterization_state(&rasterization)
            .multisample_state(&multisample)
            .depth_stencil_state(&depth_stencil)
            .color_blend_state(&color_blend)
            .dynamic_state(&dynamic_info)
            .layout(layout)
            .push_next(&mut rendering_info);
        let pipeline = create_graphics_pipeline(device, &info)?;
        Ok(Self {
            handle: PipelineHandle::new(device, layout, pipeline, VOXEL_WIRE_PIPELINE.sets),
        })
    }

    #[must_use]
    pub fn wire(&self) -> PipelineRef {
        self.handle.rec()
    }
}

/// 表面缓存十七条管线（光线求交五条按硬件门控建）。
pub struct GiPipelines {
    scrolling: ComputePipeline,
    eviction: ComputePipeline,
    defrag: ComputePipeline,
    alloc: ComputePipeline,
    estimation: Option<ComputePipeline>,
    light_sampling: Option<ComputePipeline>,
    emissive_plan: Option<ComputePipeline>,
    emissive_build: Option<ComputePipeline>,
    emissive_cdf_block_scan: Option<ComputePipeline>,
    emissive_cdf_scan_blocks: Option<ComputePipeline>,
    emissive_cdf_add_blocks: Option<ComputePipeline>,
    bounce_alloc: Option<ComputePipeline>,
    spatial_filter: ComputePipeline,
    temporal_filter: ComputePipeline,
    screen_guide: ComputePipeline,
    screen_gather: ComputePipeline,
    screen_temporal: ComputePipeline,
    denoise: ComputePipeline,
    upsample: ComputePipeline,
    cover: FullscreenPipeline,
    marker: FullscreenPipeline,
    wire: VoxelWirePipeline,
}

impl GiPipelines {
    pub fn new(ctx: &Context, layouts: &SetLayouts, ray_tracing: bool) -> Result<Self> {
        let rt = |desc: &PipelineDesc| {
            ray_tracing
                .then(|| ComputePipeline::new(ctx, desc, layouts))
                .transpose()
        };
        Ok(Self {
            scrolling: ComputePipeline::new(ctx, &SCROLLING_PIPELINE, layouts)?,
            eviction: ComputePipeline::new(ctx, &EVICTION_PIPELINE, layouts)?,
            defrag: ComputePipeline::new(ctx, &DEFRAG_PIPELINE, layouts)?,
            alloc: ComputePipeline::new(ctx, &PATCH_ALLOC_PIPELINE, layouts)?,
            estimation: rt(&ESTIMATION_PIPELINE)?,
            light_sampling: rt(&LIGHT_SAMPLING_PIPELINE)?,
            emissive_plan: rt(&EMISSIVE_PLAN_PIPELINE)?,
            emissive_build: rt(&EMISSIVE_BUILD_PIPELINE)?,
            emissive_cdf_block_scan: rt(&EMISSIVE_CDF_BLOCK_SCAN_PIPELINE)?,
            emissive_cdf_scan_blocks: rt(&EMISSIVE_CDF_SCAN_BLOCKS_PIPELINE)?,
            emissive_cdf_add_blocks: rt(&EMISSIVE_CDF_ADD_BLOCKS_PIPELINE)?,
            bounce_alloc: rt(&BOUNCE_ALLOC_PIPELINE)?,
            spatial_filter: ComputePipeline::new(ctx, &SPATIAL_FILTER_PIPELINE, layouts)?,
            temporal_filter: ComputePipeline::new(ctx, &TEMPORAL_FILTER_PIPELINE, layouts)?,
            screen_guide: ComputePipeline::new(ctx, &SCREEN_GUIDE_PIPELINE, layouts)?,
            screen_gather: ComputePipeline::new(ctx, &SCREEN_GATHER_PIPELINE, layouts)?,
            screen_temporal: ComputePipeline::new(ctx, &SCREEN_TEMPORAL_PIPELINE, layouts)?,
            denoise: ComputePipeline::new(ctx, &DENOISE_PIPELINE, layouts)?,
            upsample: ComputePipeline::new(ctx, &UPSAMPLE_PIPELINE, layouts)?,
            cover: FullscreenPipeline::new(ctx, &PATCH_VIEW_PIPELINE, layouts)?,
            marker: FullscreenPipeline::new(ctx, &PATCH_MARKER_PIPELINE, layouts)?,
            wire: VoxelWirePipeline::new(ctx, layouts)?,
        })
    }

    /// 按脏着色器集合原位重建受影响的 GI 管线（调用方须先完成 `device_wait_idle`）。
    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.scrolling.reload_if_affected(
            ctx,
            &SCROLLING_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.eviction.reload_if_affected(
            ctx,
            &EVICTION_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.defrag.reload_if_affected(
            ctx,
            &DEFRAG_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.alloc.reload_if_affected(
            ctx,
            &PATCH_ALLOC_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        let mut opt = |slot: &mut Option<ComputePipeline>, desc: &PipelineDesc| -> Result<()> {
            if let Some(pipe) = slot {
                pipe.reload_if_affected(ctx, desc, layouts, overrides, dirty, rebuilt)?;
            }
            Ok(())
        };
        opt(&mut self.estimation, &ESTIMATION_PIPELINE)?;
        opt(&mut self.light_sampling, &LIGHT_SAMPLING_PIPELINE)?;
        opt(&mut self.emissive_plan, &EMISSIVE_PLAN_PIPELINE)?;
        opt(&mut self.emissive_build, &EMISSIVE_BUILD_PIPELINE)?;
        opt(
            &mut self.emissive_cdf_block_scan,
            &EMISSIVE_CDF_BLOCK_SCAN_PIPELINE,
        )?;
        opt(
            &mut self.emissive_cdf_scan_blocks,
            &EMISSIVE_CDF_SCAN_BLOCKS_PIPELINE,
        )?;
        opt(
            &mut self.emissive_cdf_add_blocks,
            &EMISSIVE_CDF_ADD_BLOCKS_PIPELINE,
        )?;
        opt(&mut self.bounce_alloc, &BOUNCE_ALLOC_PIPELINE)?;
        self.spatial_filter.reload_if_affected(
            ctx,
            &SPATIAL_FILTER_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.temporal_filter.reload_if_affected(
            ctx,
            &TEMPORAL_FILTER_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.screen_guide.reload_if_affected(
            ctx,
            &SCREEN_GUIDE_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.screen_gather.reload_if_affected(
            ctx,
            &SCREEN_GATHER_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.screen_temporal.reload_if_affected(
            ctx,
            &SCREEN_TEMPORAL_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.denoise.reload_if_affected(
            ctx,
            &DENOISE_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.upsample.reload_if_affected(
            ctx,
            &UPSAMPLE_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.cover.reload_if_affected(
            ctx,
            &PATCH_VIEW_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.marker.reload_if_affected(
            ctx,
            &PATCH_MARKER_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        if dirty.contains(VOXEL_WIRE_PIPELINE.shader.name) {
            self.wire = VoxelWirePipeline::new_with(ctx, layouts, overrides)?;
            rebuilt.push(VOXEL_WIRE_PIPELINE.label);
        }
        Ok(())
    }

    #[must_use]
    pub fn scrolling(&self) -> ComputeHandles {
        self.scrolling.handles()
    }
    #[must_use]
    pub fn eviction(&self) -> ComputeHandles {
        self.eviction.handles()
    }
    #[must_use]
    pub fn defrag(&self) -> ComputeHandles {
        self.defrag.handles()
    }
    #[must_use]
    pub fn alloc(&self) -> ComputeHandles {
        self.alloc.handles()
    }
    #[must_use]
    pub fn estimation(&self) -> Option<ComputeHandles> {
        self.estimation.as_ref().map(ComputePipeline::handles)
    }
    #[must_use]
    pub fn light_sampling(&self) -> Option<ComputeHandles> {
        self.light_sampling.as_ref().map(ComputePipeline::handles)
    }
    #[must_use]
    pub fn emissive_plan(&self) -> Option<ComputeHandles> {
        self.emissive_plan.as_ref().map(ComputePipeline::handles)
    }
    #[must_use]
    pub fn emissive_build(&self) -> Option<ComputeHandles> {
        self.emissive_build.as_ref().map(ComputePipeline::handles)
    }
    #[must_use]
    pub fn emissive_cdf(&self) -> Option<(ComputeHandles, ComputeHandles, ComputeHandles)> {
        Some((
            self.emissive_cdf_block_scan.as_ref()?.handles(),
            self.emissive_cdf_scan_blocks.as_ref()?.handles(),
            self.emissive_cdf_add_blocks.as_ref()?.handles(),
        ))
    }
    #[must_use]
    pub fn bounce_alloc(&self) -> Option<ComputeHandles> {
        self.bounce_alloc.as_ref().map(ComputePipeline::handles)
    }
    #[must_use]
    pub fn spatial_filter(&self) -> ComputeHandles {
        self.spatial_filter.handles()
    }
    #[must_use]
    pub fn temporal_filter(&self) -> ComputeHandles {
        self.temporal_filter.handles()
    }
    #[must_use]
    pub fn screen_guide(&self) -> ComputeHandles {
        self.screen_guide.handles()
    }
    #[must_use]
    pub fn screen_gather(&self) -> ComputeHandles {
        self.screen_gather.handles()
    }
    #[must_use]
    pub fn screen_temporal(&self) -> ComputeHandles {
        self.screen_temporal.handles()
    }
    #[must_use]
    pub fn denoise(&self) -> ComputeHandles {
        self.denoise.handles()
    }
    #[must_use]
    pub fn upsample(&self) -> ComputeHandles {
        self.upsample.handles()
    }
    #[must_use]
    pub fn cover(&self) -> PipelineRef {
        self.cover.rec()
    }
    #[must_use]
    pub fn marker(&self) -> PipelineRef {
        self.marker.rec()
    }
    #[must_use]
    pub fn wire(&self) -> PipelineRef {
        self.wire.wire()
    }
}
