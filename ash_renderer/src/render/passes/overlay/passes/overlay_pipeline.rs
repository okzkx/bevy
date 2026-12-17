//! overlay 图形管线：画 egui 镶嵌出的顶点。
//!
//! - **set0 与场景管线共用**：layout 只声明常驻表 set0（UI 无 UBO）。切换管线后 set0
//!   要按本管线的 layout 重绑（同一个集，不同 layout 对象）。
//! - **push 16B**：screen_size @0 + tex_index @8 + sampler_index @12，逐 draw 打包；
//!   screen_size 用 points（与顶点 pos 同域）。
//! - **不声明深度**：本管线画在 SMAA neighborhood 开的渲染实例里，该实例只挂 color
//!   附件。未启用 dynamicRenderingUnusedAttachments 时，实例深度附件为 NULL 要求
//!   管线的 `depthAttachmentFormat` 必须是 `UNDEFINED`（`VUID-08913`），深度测试/写入全关。
//! - **混合**：color = `(ONE, ONE_MINUS_SRC_ALPHA)`，alpha = `(ONE_MINUS_DST_ALPHA, ONE)`（预乘 sRGBA）。
//! - **不剔除**：epaint 不保证 UI 顶点绕向一致。

use ash::{vk, Device};
use bevy::log::info;

use crate::common::bytes::{put_f32s, put_u32};
use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::{stages, DescSet, SetLayouts};
use crate::render::core::binding::shader_abi;
use crate::render::core::binding::shader_overrides::ShaderOverrides;
use crate::render::core::device::buffer::BufferHandle;
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::graphics::{create_graphics_pipeline, PipelineHandle};
use crate::render::core::record::graphics::{
    bind_graphics, bind_vertex_index, set_viewport, PipelineRef,
};
use crate::render::resident::tables::bindless_texture_table::BINDLESS_TEXTURE_SET_DESC;

/// push 范围覆盖全 16B、双阶段：screen_size 在 vertex 用，槽位在 fragment 用。
pub(crate) static OVERLAY_PIPELINE: PipelineDesc = PipelineDesc {
    label: "overlay_draw",
    shader: &shader_abi::OVERLAY_DRAW,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[&BINDLESS_TEXTURE_SET_DESC],
    push: Some(PushRange {
        stages: stages(&[vk::ShaderStageFlags::VERTEX, vk::ShaderStageFlags::FRAGMENT]),
        size: UI_PUSH_CONSTANTS_SIZE,
    }),
    color_formats: &[crate::render::core::device::swapchain::SWAPCHAIN_COLOR_FORMAT],
    depth_format: None,
};

#[repr(C)]
struct UiPushLayout {
    screen_size: [f32; 2],
    tex_index: u32,
    sampler_index: u32,
}

const _: () = {
    assert!(std::mem::offset_of!(UiPushLayout, screen_size) == 0);
    assert!(std::mem::offset_of!(UiPushLayout, tex_index) == 8);
    assert!(std::mem::offset_of!(UiPushLayout, sampler_index) == 12);
    assert!(std::mem::size_of::<UiPushLayout>() == 16);
};

/// overlay push constant 总长。
pub(crate) const UI_PUSH_CONSTANTS_SIZE: u32 = 16;

/// UI 顶点步长 20B（[`super::super::resources::UiVertex`] 的 pos 8 + uv 8 + color 4）。
pub(crate) const UI_VERTEX_STRIDE: u32 = 20;

#[must_use]
pub(crate) fn pack_ui_push(
    screen_size: [f32; 2],
    tex_index: u32,
    sampler_index: u32,
) -> [u8; UI_PUSH_CONSTANTS_SIZE as usize] {
    let mut out = [0u8; UI_PUSH_CONSTANTS_SIZE as usize];
    put_f32s(&mut out, 0, &screen_size);
    put_u32(&mut out, 8, tex_index);
    put_u32(&mut out, 12, sampler_index);
    out
}

/// 一个 UI clip 的 draw 参数：UI 环内的索引/顶点定位 + scissor（物理像素）+ 纹理/采样器槽位。
#[derive(Clone, Copy, Debug)]
pub struct UiDrawCall {
    pub index_count: u32,
    pub first_index: u32,
    pub vertex_base: u32,
    /// (x, y, w, h) 物理像素，左上原点——Vulkan scissor 同域。
    pub scissor: [u32; 4],
    /// b0 贴图数组下标（push 的 tex_index）。
    pub texture: u32,
    /// b1 采样器数组下标（push 的 sampler_index）。
    pub sampler: u32,
}

/// 一次 UI 绘制的全部产物（`overlay::framework::paint` 组装，`render::frame::record_frame` 消费）。
pub struct UiPaint {
    /// 屏幕尺寸，单位 points（push 的 screen_size；已除过 ppp）。
    pub screen_pt: [f32; 2],
    /// 每个 clip 一条 draw，各带自己的 scissor 与纹理/采样器槽位（静止帧共享缓存切片零分配）。
    pub draws: std::sync::Arc<[UiDrawCall]>,
}

impl UiPaint {
    /// 录制 UI 绘制，接在 neighborhood 的同一次渲染里（按光栅序盖在场景之上）。
    pub fn record(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        overlay: PipelineRef,
        bindless_set: DescSet,
        extent: vk::Extent2D,
        buffers: (BufferHandle, BufferHandle),
    ) {
        unsafe {
            bind_graphics(device, cb, &overlay, &[bindless_set]);
            set_viewport(device, cb, extent);
            bind_vertex_index(device, cb, buffers.0.raw(), buffers.1.raw());
            for call in self.draws.iter() {
                device.cmd_set_scissor(
                    cb,
                    0,
                    &[vk::Rect2D {
                        offset: vk::Offset2D {
                            x: call.scissor[0] as i32,
                            y: call.scissor[1] as i32,
                        },
                        extent: vk::Extent2D {
                            width: call.scissor[2],
                            height: call.scissor[3],
                        },
                    }],
                );
                let ui_push = pack_ui_push(self.screen_pt, call.texture, call.sampler);
                device.cmd_push_constants(
                    cb,
                    overlay.layout,
                    vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                    0,
                    &ui_push,
                );
                device.cmd_draw_indexed(
                    cb,
                    call.index_count,
                    1,
                    call.first_index,
                    call.vertex_base as i32,
                    0,
                );
            }
        }
    }
}

/// ⑧ UI 绘制束：overlay 管线 + 本帧 UI 绘制产物 + 顶点/索引环 buffer。
pub struct UiDraw<'a> {
    pub overlay: PipelineRef,
    pub paint: &'a UiPaint,
    pub buffers: (BufferHandle, BufferHandle),
}

impl UiDraw<'_> {
    /// 录制 UI 绘制，接在 neighborhood 的同一次渲染里。
    pub fn record(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        bindless_set: DescSet,
        extent: vk::Extent2D,
    ) {
        self.paint
            .record(device, cb, self.overlay, bindless_set, extent, self.buffers);
    }
}

/// overlay 图形管线 + pipeline layout（由 `OverlayGpu` 独占，不单独作为 ECS 资源）。
pub(crate) struct OverlayPipeline {
    handle: PipelineHandle,
}

impl OverlayPipeline {
    /// 按 [`OVERLAY_PIPELINE`] 建管线（全有或全无）。
    ///
    /// # Errors
    /// 配方对账不过，或 layout / shader module / pipeline 任一创建失败。
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        Self::new_with(ctx, layouts, &ShaderOverrides::default())
    }

    pub(crate) fn new_with(
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
    ) -> Result<Self> {
        OVERLAY_PIPELINE.build_with(
            ctx,
            layouts,
            overrides.resolve(OVERLAY_PIPELINE.shader),
            |layout, stages| unsafe { Self::create_pipeline(&ctx.device, layout, stages) },
        )
    }

    /// # Safety
    /// `layout` 与 `stages` 里的 module 须为合法句柄。
    unsafe fn create_pipeline(
        device: &Device,
        layout: vk::PipelineLayout,
        stages: &[vk::PipelineShaderStageCreateInfo<'_>],
    ) -> Result<Self> {
        let vertex_binding = [vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(UI_VERTEX_STRIDE)
            .input_rate(vk::VertexInputRate::VERTEX)];
        let vertex_attributes = [
            vk::VertexInputAttributeDescription::default()
                .location(0)
                .binding(0)
                .format(vk::Format::R32G32_SFLOAT)
                .offset(0),
            vk::VertexInputAttributeDescription::default()
                .location(1)
                .binding(0)
                .format(vk::Format::R32G32_SFLOAT)
                .offset(8),
            vk::VertexInputAttributeDescription::default()
                .location(2)
                .binding(0)
                .format(vk::Format::R8G8B8A8_UNORM)
                .offset(16),
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&vertex_binding)
            .vertex_attribute_descriptions(&vertex_attributes);
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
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
        // 深度读写全关且 `depth_format: None`（即 `vk::Format::UNDEFINED`，满足 VUID-08913：
        // neighborhood 渲染实例不挂深度附件）。
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(false)
            .depth_write_enable(false);
        let blend_attachment = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::ONE)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_DST_ALPHA)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let color_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_attachment);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic_info =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let mut rendering_info = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(OVERLAY_PIPELINE.color_formats)
            .depth_attachment_format(
                OVERLAY_PIPELINE
                    .depth_format
                    .unwrap_or(vk::Format::UNDEFINED),
            );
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
            "overlay 管线就绪: dynamic rendering（color {:?}，depth {:?} 无深度附件），\
             顶点输入 20B（pos/uv/color @ 0/8/16），blend 开，剔除关，set0 共享常驻表，push 16B",
            OVERLAY_PIPELINE.color_formats, OVERLAY_PIPELINE.depth_format
        );
        Ok(Self {
            handle: PipelineHandle::new(device, layout, pipeline, OVERLAY_PIPELINE.sets),
        })
    }

    #[must_use]
    pub(crate) fn rec(&self) -> PipelineRef {
        self.handle.rec()
    }
}
