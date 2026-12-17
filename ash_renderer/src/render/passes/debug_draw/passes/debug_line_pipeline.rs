//! 3D 调试线框图形管线与录制束：
//! - 画在 `record_neighborhood_with` 打开的 swapchain 渲染实例内、UI 之前（无深度附件，满足 VUID-08913）；
//! - 读取 `FRAME_UNIFORM_SET_DESC`（set 0）与 `GBUFFER_SAMPLED_SET_DESC`（set 1，b3 场景深度）做反向 Z 对比；
//! - 前景实亮、被挡按 `occluded_alpha` 半透虚化，标准 alpha 混合落入 `B8G8R8A8_SRGB`。

use std::slice;

use ash::{vk, Device};
use bevy::log::info;

use crate::common::bytes::{put_f32, put_u32s};
use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::{DescSet, SetLayouts};
use crate::render::core::binding::shader_abi;
use crate::render::core::binding::shader_overrides::ShaderOverrides;
use crate::render::core::device::buffer::BufferHandle;
use crate::render::core::device::context::Context;
use crate::render::core::device::swapchain::SWAPCHAIN_COLOR_FORMAT;
use crate::render::core::pipeline::graphics::{create_graphics_pipeline, PipelineHandle};
use crate::render::core::record::graphics::{bind_graphics, set_viewport_scissor, PipelineRef};
use crate::render::passes::gbuffer::gbuffer_targets::GBUFFER_SAMPLED_SET_DESC;
use crate::render::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;

use super::super::config::DEBUG_LINE_VERTEX_STRIDE;

/// 3D 调试线框 push constant 长度 16B（width/height/occluded_alpha/depth_bias）。
pub(crate) const DEBUG_LINE_PUSH_SIZE: u32 = 16;

/// 默认反向 Z 微偏置：避免贴着墙体/地面的包围盒边线与表面 z-fighting。
const DEFAULT_DEPTH_BIAS: f32 = 1.5e-4;

#[repr(C)]
struct DebugLinePushLayout {
    width: u32,
    height: u32,
    occluded_alpha: f32,
    depth_bias: f32,
}

const _: () = {
    assert!(std::mem::offset_of!(DebugLinePushLayout, width) == 0);
    assert!(std::mem::offset_of!(DebugLinePushLayout, height) == 4);
    assert!(std::mem::offset_of!(DebugLinePushLayout, occluded_alpha) == 8);
    assert!(std::mem::offset_of!(DebugLinePushLayout, depth_bias) == 12);
    assert!(std::mem::size_of::<DebugLinePushLayout>() == DEBUG_LINE_PUSH_SIZE as usize);
};

/// 3D 调试线框管线配方（登记于 `ALL_PIPELINES`，与 `debug_lines.wgsl` ABI 自动对账）。
pub(crate) static DEBUG_LINE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "debug_lines",
    shader: &shader_abi::DEBUG_LINES,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[&FRAME_UNIFORM_SET_DESC, &GBUFFER_SAMPLED_SET_DESC],
    push: Some(PushRange {
        stages: vk::ShaderStageFlags::FRAGMENT,
        size: DEBUG_LINE_PUSH_SIZE,
    }),
    color_formats: &[SWAPCHAIN_COLOR_FORMAT],
    depth_format: None,
};

/// 打包 16B push constant。
#[must_use]
pub(crate) fn pack_debug_line_push(
    extent: vk::Extent2D,
    occluded_alpha: f32,
) -> [u8; DEBUG_LINE_PUSH_SIZE as usize] {
    let mut out = [0u8; DEBUG_LINE_PUSH_SIZE as usize];
    put_u32s(&mut out, 0, &[extent.width, extent.height]);
    put_f32(&mut out, 8, occluded_alpha.clamp(0.0, 1.0));
    put_f32(&mut out, 12, DEFAULT_DEPTH_BIAS);
    out
}

/// 一帧 3D 调试线框录制束（无可见线段时为 `None`，跳过零开销）。
#[derive(Clone, Copy)]
pub struct DebugLineDraw {
    pub pipeline: PipelineRef,
    pub vertex_buffer: BufferHandle,
    pub vertex_count: u32,
    pub push: [u8; DEBUG_LINE_PUSH_SIZE as usize],
}

impl DebugLineDraw {
    /// 在已开启的 swapchain 动态渲染实例内叠画 3D 调试线框（早于 egui UI）。
    pub fn record(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        frame_set: DescSet,
        gbuffer_set: DescSet,
        extent: vk::Extent2D,
    ) {
        if self.vertex_count < 2 {
            return;
        }
        unsafe {
            bind_graphics(device, cb, &self.pipeline, &[frame_set, gbuffer_set]);
            set_viewport_scissor(device, cb, extent);
            device.cmd_bind_vertex_buffers(cb, 0, slice::from_ref(&self.vertex_buffer.raw()), &[0]);
            device.cmd_push_constants(
                cb,
                self.pipeline.layout,
                vk::ShaderStageFlags::FRAGMENT,
                0,
                &self.push,
            );
            device.cmd_draw(cb, self.vertex_count, 1, 0, 0);
        }
    }
}

/// 3D 调试线框图形管线句柄封装。
pub(crate) struct DebugLinePipeline {
    handle: PipelineHandle,
}

impl DebugLinePipeline {
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        Self::new_with(ctx, layouts, &ShaderOverrides::default())
    }

    pub(crate) fn new_with(
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
    ) -> Result<Self> {
        DEBUG_LINE_PIPELINE.build_with(
            ctx,
            layouts,
            overrides.resolve(DEBUG_LINE_PIPELINE.shader),
            |layout, stages| unsafe { Self::create_pipeline(&ctx.device, layout, stages) },
        )
    }

    /// # Safety
    /// `layout` 与 `stages` 中的着色器模块句柄须合法且存活至管线创建结束。
    unsafe fn create_pipeline(
        device: &Device,
        layout: vk::PipelineLayout,
        stages: &[vk::PipelineShaderStageCreateInfo<'_>],
    ) -> Result<Self> {
        let vertex_binding = [vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(DEBUG_LINE_VERTEX_STRIDE)
            .input_rate(vk::VertexInputRate::VERTEX)];
        let vertex_attributes = [
            vk::VertexInputAttributeDescription::default()
                .location(0)
                .binding(0)
                .format(vk::Format::R32G32B32_SFLOAT)
                .offset(0),
            vk::VertexInputAttributeDescription::default()
                .location(1)
                .binding(0)
                .format(vk::Format::R8G8B8A8_UNORM)
                .offset(12),
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&vertex_binding)
            .vertex_attribute_descriptions(&vertex_attributes);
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
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(false)
            .depth_write_enable(false);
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
            .color_attachment_formats(DEBUG_LINE_PIPELINE.color_formats)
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
        info!(
            "3D 调试线框管线就绪: LINE_LIST（color {:?}，人工反 Z 深度对比 + 遮挡半透，16B 顶点，push 16B）",
            DEBUG_LINE_PIPELINE.color_formats
        );
        Ok(Self {
            handle: PipelineHandle::new(device, layout, pipeline, DEBUG_LINE_PIPELINE.sets),
        })
    }

    #[must_use]
    pub(crate) fn rec(&self) -> PipelineRef {
        self.handle.rec()
    }
}
