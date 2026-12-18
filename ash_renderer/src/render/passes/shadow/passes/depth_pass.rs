//! shadow 深度写入管线与逐级联 indirect 录制（不透明 + MASK 两条管线）。

use ash::{vk, Device};
use bevy::log::info;

use crate::common::bytes::put_u32;
use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::{DescSet, SetLayoutDesc, SetLayouts};
use crate::render::core::binding::shader_abi;
use crate::render::core::binding::shader_overrides::ShaderOverrides;
use crate::render::core::device::buffer::BufferHandle;
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::graphics::{create_graphics_pipeline, PipelineHandle};
use crate::render::core::pipeline::pipeline_reloader::PipelineReloader;
use crate::render::core::record::graphics::{
    bind_graphics, bind_vertex_index, full_rect, reverse_z_depth_attachment, set_viewport_scissor,
    PipelineRef,
};
use crate::render::core::target::depth::DEPTH_FORMAT;
use crate::render::resident::tables::bindless_texture_table::BINDLESS_TEXTURE_SET_DESC;
use crate::render::resident::tables::instance_table::{INDIRECT_COMMAND_SIZE, INSTANCE_SET_DESC};
use crate::render::stats::gpu_timer::{FrameMark, TimestampPoint};

use super::super::config::SHADOW_CASCADES;
use super::super::resources::{
    DOUBLE_SIDED_COMMAND_CAPACITY, MASK_COMMAND_CAPACITY, MAX_MASK_CASCADES,
    SHADOW_DOUBLE_SIDED_COUNT_OFFSET, SHADOW_MASK_COUNT_OFFSET, SHADOW_SET_DESC,
};

/// 4B push：cascade 索引。
const SHADOW_PUSH_SIZE: u32 = 4;

/// 硬件深度偏置常量（reverse-Z GREATER 下负值将投射体轻微推离光源，消除自遮蔽 Acne）。
const SHADOW_DEPTH_BIAS_CONSTANT: f32 = -0.5;
/// 硬件斜率偏置系数（按光栅三角形精确斜率施加，兼顾薄壳接缝防漏光与户外零 Acne）。
const SHADOW_DEPTH_BIAS_SLOPE: f32 = -0.85;
/// 硬件深度偏置上限（防极掠射角三角形偏置爆炸致 Peter-Panning）。
const SHADOW_DEPTH_BIAS_CLAMP: f32 = -0.01;

pub(crate) static SHADOW_WRITE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "shadow_write",
    shader: &shader_abi::SHADOW_WRITE,
    entries: &[c"vs_main"],
    sets: &[&INSTANCE_SET_DESC, &SHADOW_SET_DESC],
    push: Some(PushRange {
        stages: vk::ShaderStageFlags::VERTEX,
        size: SHADOW_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: Some(DEPTH_FORMAT),
};

pub(crate) static SHADOW_WRITE_MASK_PIPELINE: PipelineDesc = PipelineDesc {
    label: "shadow_write_mask",
    shader: &shader_abi::SHADOW_WRITE_MASK,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[
        &INSTANCE_SET_DESC,
        &SHADOW_SET_DESC,
        &BINDLESS_TEXTURE_SET_DESC,
    ],
    push: Some(PushRange {
        stages: vk::ShaderStageFlags::VERTEX,
        size: SHADOW_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: Some(DEPTH_FORMAT),
};

/// 一帧 shadow 深度绘制的录制输入。
#[derive(Clone, Copy)]
pub struct ShadowWriteDraw {
    pub pipeline: PipelineRef,
    /// 开启硬件背面剔除时绑定无剔除深度管线绘制双面不透明命令环；关闭时为 `None`（全部合走主不透明通道）。
    pub double_sided_pipeline: Option<PipelineRef>,
    pub mask_pipeline: PipelineRef,
    pub instance_set: DescSet,
    pub bindless_set: DescSet,
    pub views: [vk::ImageView; SHADOW_CASCADES],
    pub map_size: u32,
    pub commands: [BufferHandle; SHADOW_CASCADES],
    pub double_sided_commands: [BufferHandle; SHADOW_CASCADES],
    pub mask_commands: [BufferHandle; MAX_MASK_CASCADES],
    pub vertex_buffer: BufferHandle,
    pub index_buffer: BufferHandle,
    pub command_count: u32,
    pub counts: BufferHandle,
    pub compact: bool,
    /// 本帧实际要光栅化的级联掩码（bit c = 1 才录制级联 c）。
    pub dirty_mask: u8,
    /// 本帧启用 MASK 镂空裁切的级联数（1..=3）。
    pub mask_cascades: u32,
}

/// 阴影深度管线构建选项。
#[derive(Clone, Copy)]
struct ShadowPipelineSpec {
    sets: &'static [&'static SetLayoutDesc],
    with_uv: bool,
    depth_clamp: bool,
    bias_clamp: f32,
    cull_mode: vk::CullModeFlags,
    depth_format: vk::Format,
}

/// shadow 深度绘制管线组：不透明单面剔除 + 不透明无剔除兜底 + MASK 裁切。
pub struct ShadowPipeline {
    depth_cull_back: PipelineHandle,
    depth_cull_none: PipelineHandle,
    mask: PipelineHandle,
}

impl ShadowPipeline {
    pub fn new(ctx: &Context, layouts: &SetLayouts, depth_format: vk::Format) -> Result<Self> {
        Self::new_with(ctx, layouts, depth_format, &ShaderOverrides::default())
    }

    pub(crate) fn new_with(
        ctx: &Context,
        layouts: &SetLayouts,
        depth_format: vk::Format,
        overrides: &ShaderOverrides,
    ) -> Result<Self> {
        let depth_clamp = ctx.depth_clamp_supported();
        let bias_clamp = if ctx.depth_bias_clamp_supported() {
            SHADOW_DEPTH_BIAS_CLAMP
        } else {
            0.0
        };
        let depth_cull_back = SHADOW_WRITE_PIPELINE.build_with(
            ctx,
            layouts,
            overrides.resolve(SHADOW_WRITE_PIPELINE.shader),
            |layout, stages| {
                Self::create_pipeline(
                    &ctx.device,
                    layout,
                    stages,
                    ShadowPipelineSpec {
                        sets: SHADOW_WRITE_PIPELINE.sets,
                        with_uv: false,
                        depth_clamp,
                        bias_clamp,
                        cull_mode: vk::CullModeFlags::BACK,
                        depth_format,
                    },
                )
            },
        )?;
        let depth_cull_none = SHADOW_WRITE_PIPELINE.build_with(
            ctx,
            layouts,
            overrides.resolve(SHADOW_WRITE_PIPELINE.shader),
            |layout, stages| {
                Self::create_pipeline(
                    &ctx.device,
                    layout,
                    stages,
                    ShadowPipelineSpec {
                        sets: SHADOW_WRITE_PIPELINE.sets,
                        with_uv: false,
                        depth_clamp,
                        bias_clamp,
                        cull_mode: vk::CullModeFlags::NONE,
                        depth_format,
                    },
                )
            },
        )?;
        let mask = SHADOW_WRITE_MASK_PIPELINE.build_with(
            ctx,
            layouts,
            overrides.resolve(SHADOW_WRITE_MASK_PIPELINE.shader),
            |layout, stages| {
                Self::create_pipeline(
                    &ctx.device,
                    layout,
                    stages,
                    ShadowPipelineSpec {
                        sets: SHADOW_WRITE_MASK_PIPELINE.sets,
                        with_uv: true,
                        depth_clamp,
                        bias_clamp,
                        cull_mode: vk::CullModeFlags::NONE,
                        depth_format,
                    },
                )
            },
        )?;
        info!(
            "shadow 管线就绪: 真正无 FS 不透明双变体（BACK/NONE）+ MASK 自动导数 mip 裁切\
             （format={depth_format:?}, depthClamp={depth_clamp}, depthBias=[{SHADOW_DEPTH_BIAS_CONSTANT}, {SHADOW_DEPTH_BIAS_SLOPE}, clamp={bias_clamp}]）"
        );
        Ok(Self {
            depth_cull_back,
            depth_cull_none,
            mask,
        })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        r: &mut PipelineReloader<'_>,
        depth_format: vk::Format,
    ) -> Result<bool> {
        let depth_dirty = r.is_dirty(&SHADOW_WRITE_PIPELINE);
        let mask_dirty = r.is_dirty(&SHADOW_WRITE_MASK_PIPELINE);
        if !depth_dirty && !mask_dirty {
            return Ok(false);
        }
        let ctx = r.ctx();
        let layouts = r.layouts();
        let overrides = r.overrides();
        let depth_clamp = ctx.depth_clamp_supported();
        let bias_clamp = if ctx.depth_bias_clamp_supported() {
            SHADOW_DEPTH_BIAS_CLAMP
        } else {
            0.0
        };
        if depth_dirty {
            let back = SHADOW_WRITE_PIPELINE.build_with(
                ctx,
                layouts,
                overrides.resolve(SHADOW_WRITE_PIPELINE.shader),
                |layout, stages| {
                    Self::create_pipeline(
                        &ctx.device,
                        layout,
                        stages,
                        ShadowPipelineSpec {
                            sets: SHADOW_WRITE_PIPELINE.sets,
                            with_uv: false,
                            depth_clamp,
                            bias_clamp,
                            cull_mode: vk::CullModeFlags::BACK,
                            depth_format,
                        },
                    )
                },
            )?;
            let none = SHADOW_WRITE_PIPELINE.build_with(
                ctx,
                layouts,
                overrides.resolve(SHADOW_WRITE_PIPELINE.shader),
                |layout, stages| {
                    Self::create_pipeline(
                        &ctx.device,
                        layout,
                        stages,
                        ShadowPipelineSpec {
                            sets: SHADOW_WRITE_PIPELINE.sets,
                            with_uv: false,
                            depth_clamp,
                            bias_clamp,
                            cull_mode: vk::CullModeFlags::NONE,
                            depth_format,
                        },
                    )
                },
            )?;
            self.depth_cull_back = back;
            self.depth_cull_none = none;
            r.record_rebuilt(&SHADOW_WRITE_PIPELINE);
        }
        if mask_dirty {
            self.mask = SHADOW_WRITE_MASK_PIPELINE.build_with(
                ctx,
                layouts,
                overrides.resolve(SHADOW_WRITE_MASK_PIPELINE.shader),
                |layout, stages| {
                    Self::create_pipeline(
                        &ctx.device,
                        layout,
                        stages,
                        ShadowPipelineSpec {
                            sets: SHADOW_WRITE_MASK_PIPELINE.sets,
                            with_uv: true,
                            depth_clamp,
                            bias_clamp,
                            cull_mode: vk::CullModeFlags::NONE,
                            depth_format,
                        },
                    )
                },
            )?;
            r.record_rebuilt(&SHADOW_WRITE_MASK_PIPELINE);
        }
        Ok(true)
    }

    fn create_pipeline(
        device: &Device,
        layout: vk::PipelineLayout,
        stages: &[vk::PipelineShaderStageCreateInfo<'_>],
        spec: ShadowPipelineSpec,
    ) -> Result<PipelineHandle> {
        let vertex_binding = [vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(crate::render::core::asset::mesh_convert::VERTEX_STRIDE as u32)
            .input_rate(vk::VertexInputRate::VERTEX)];
        let position = vk::VertexInputAttributeDescription::default()
            .location(0)
            .binding(0)
            .format(vk::Format::R32G32B32_SFLOAT)
            .offset(0);
        let uv = vk::VertexInputAttributeDescription::default()
            .location(2)
            .binding(0)
            .format(vk::Format::R32G32_SFLOAT)
            .offset(24);
        let vertex_attributes: Vec<_> = if spec.with_uv {
            vec![position, uv]
        } else {
            vec![position]
        };
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&vertex_binding)
            .vertex_attribute_descriptions(&vertex_attributes);
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .depth_clamp_enable(spec.depth_clamp)
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(spec.cull_mode)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .depth_bias_enable(true)
            .depth_bias_constant_factor(SHADOW_DEPTH_BIAS_CONSTANT)
            .depth_bias_slope_factor(SHADOW_DEPTH_BIAS_SLOPE)
            .depth_bias_clamp(spec.bias_clamp)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(true)
            .depth_compare_op(vk::CompareOp::GREATER)
            .min_depth_bounds(0.0)
            .max_depth_bounds(1.0);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic_info =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let mut rendering_info =
            vk::PipelineRenderingCreateInfo::default().depth_attachment_format(spec.depth_format);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport_state)
            .rasterization_state(&rasterization)
            .multisample_state(&multisample)
            .depth_stencil_state(&depth_stencil)
            .dynamic_state(&dynamic_info)
            .layout(layout)
            .push_next(&mut rendering_info);
        let pipeline = create_graphics_pipeline(device, &info)?;
        Ok(PipelineHandle::new(device, layout, pipeline, spec.sets))
    }

    #[must_use]
    pub(crate) fn rec_for(&self, backface_culling: bool) -> PipelineRef {
        if backface_culling {
            self.depth_cull_back.rec()
        } else {
            self.depth_cull_none.rec()
        }
    }

    #[must_use]
    pub(crate) fn cull_none_rec(&self) -> PipelineRef {
        self.depth_cull_none.rec()
    }

    #[must_use]
    pub(crate) fn mask_rec(&self) -> PipelineRef {
        self.mask.rec()
    }
}

impl ShadowWriteDraw {
    /// 按 `dirty_mask` 逐级联录制动态渲染与 indirect draw，并写齐 c0..c2 计时点。
    pub(crate) fn record(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        shadow_set: DescSet,
        mark: Option<&FrameMark<'_>>,
    ) {
        unsafe {
            for (c, map_view) in self.views.iter().enumerate() {
                if (self.dirty_mask & (1u8 << c)) != 0 {
                    self.record_cascade(device, cb, shadow_set, c, *map_view);
                }
                if let Some(mark) = mark {
                    match c {
                        0 => mark.mark(TimestampPoint::ShadowC0),
                        1 => mark.mark(TimestampPoint::ShadowC1),
                        2 => mark.mark(TimestampPoint::ShadowC2),
                        _ => {}
                    }
                }
            }
        }
    }

    /// 录制单个级联的动态渲染与不透明/MASK indirect draw。
    ///
    /// # Safety
    /// 调用方须保证 `cb` 处于录制态且本帧槽资源与描述符集句柄均有效。
    unsafe fn record_cascade(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        shadow_set: DescSet,
        c: usize,
        map_view: vk::ImageView,
    ) {
        let map_extent = vk::Extent2D {
            width: self.map_size,
            height: self.map_size,
        };
        let shadow_depth_attachment = reverse_z_depth_attachment(map_view);
        let mut cascade_push = [0u8; 4];
        put_u32(&mut cascade_push, 0, c as u32);
        // 双面不透明与 MASK 命令环均按各自紧凑容量分配，上限显式夹紧防极密场景越界。
        let ds_draw_cap = self.command_count.min(DOUBLE_SIDED_COMMAND_CAPACITY);
        let mask_draw_cap = self.command_count.min(MASK_COMMAND_CAPACITY);
        unsafe {
            device.cmd_begin_rendering(
                cb,
                &vk::RenderingInfo::default()
                    .render_area(full_rect(map_extent))
                    .layer_count(1)
                    .depth_attachment(&shadow_depth_attachment),
            );
            bind_graphics(device, cb, &self.pipeline, &[self.instance_set, shadow_set]);
            bind_vertex_index(
                device,
                cb,
                self.vertex_buffer.raw(),
                self.index_buffer.raw(),
            );
            set_viewport_scissor(device, cb, map_extent);
            device.cmd_push_constants(
                cb,
                self.pipeline.layout,
                vk::ShaderStageFlags::VERTEX,
                0,
                &cascade_push,
            );
            if self.compact {
                device.cmd_draw_indexed_indirect_count(
                    cb,
                    self.commands[c].raw(),
                    0,
                    self.counts.raw(),
                    u64::from(c as u32) * 4,
                    self.command_count,
                    INDIRECT_COMMAND_SIZE as u32,
                );
            } else {
                device.cmd_draw_indexed_indirect(
                    cb,
                    self.commands[c].raw(),
                    0,
                    self.command_count,
                    INDIRECT_COMMAND_SIZE as u32,
                );
            }
            // 双面不透明独立无 FS 通道（覆全 4 级 c0..c3，双面数为 0 时 GPU 零绘制开销）。
            if let Some(ds_pipeline) = self.double_sided_pipeline {
                bind_graphics(device, cb, &ds_pipeline, &[self.instance_set, shadow_set]);
                device.cmd_push_constants(
                    cb,
                    ds_pipeline.layout,
                    vk::ShaderStageFlags::VERTEX,
                    0,
                    &cascade_push,
                );
                if self.compact {
                    device.cmd_draw_indexed_indirect_count(
                        cb,
                        self.double_sided_commands[c].raw(),
                        0,
                        self.counts.raw(),
                        u64::from(SHADOW_DOUBLE_SIDED_COUNT_OFFSET) + u64::from(c as u32) * 4,
                        ds_draw_cap,
                        INDIRECT_COMMAND_SIZE as u32,
                    );
                } else {
                    device.cmd_draw_indexed_indirect(
                        cb,
                        self.double_sided_commands[c].raw(),
                        0,
                        ds_draw_cap,
                        INDIRECT_COMMAND_SIZE as u32,
                    );
                }
            }
            if c < MAX_MASK_CASCADES && (!self.compact || (c as u32) < self.mask_cascades) {
                bind_graphics(
                    device,
                    cb,
                    &self.mask_pipeline,
                    &[self.instance_set, shadow_set, self.bindless_set],
                );
                bind_vertex_index(
                    device,
                    cb,
                    self.vertex_buffer.raw(),
                    self.index_buffer.raw(),
                );
                set_viewport_scissor(device, cb, map_extent);
                device.cmd_push_constants(
                    cb,
                    self.mask_pipeline.layout,
                    vk::ShaderStageFlags::VERTEX,
                    0,
                    &cascade_push,
                );
                if self.compact {
                    device.cmd_draw_indexed_indirect_count(
                        cb,
                        self.mask_commands[c].raw(),
                        0,
                        self.counts.raw(),
                        u64::from(SHADOW_MASK_COUNT_OFFSET) + u64::from(c as u32) * 4,
                        mask_draw_cap,
                        INDIRECT_COMMAND_SIZE as u32,
                    );
                } else {
                    device.cmd_draw_indexed_indirect(
                        cb,
                        self.mask_commands[c].raw(),
                        0,
                        mask_draw_cap,
                        INDIRECT_COMMAND_SIZE as u32,
                    );
                }
            }
            device.cmd_end_rendering(cb);
        }
    }
}
