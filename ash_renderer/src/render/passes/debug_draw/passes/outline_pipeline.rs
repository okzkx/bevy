//! 选中物体描边双步图形管线与录制束：
//! 1. [`OUTLINE_MASK_PIPELINE`]（`outline_mask.wgsl`）：把选中实体或其父节点子树全部已驻留图元
//!    画进单通道 `R8_UNORM` 剪影掩码（`BlendOp::MAX` 合并前景 1.0 与被挡 0.5）；
//! 2. [`OUTLINE_COMPOSITE_PIPELINE`]（`outline_composite.wgsl`）：挂在 `record_neighborhood_with`
//!    显示域渲染内、调试线与 UI 之前，对掩码做外扩边缘提取并叠画到 `B8G8R8A8_SRGB`。

use std::slice;

use ash::{vk, Device};
use bevy::log::info;
use bevy::math::{Mat4, Vec4};

use crate::common::bytes::{put_f32s, put_u32s};
use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::{DescSet, SetLayouts};
use crate::render::core::binding::shader_abi;
use crate::render::core::binding::shader_overrides::ShaderOverrides;
use crate::render::core::device::barrier::ImageBarrier;
use crate::render::core::device::buffer::BufferHandle;
use crate::render::core::device::swapchain::SWAPCHAIN_COLOR_FORMAT;
use crate::render::core::pipeline::graphics::{
    create_graphics_pipeline, scene_vertex_input_attributes, scene_vertex_input_binding,
    PipelineHandle,
};
use crate::render::core::record::graphics::{bind_graphics, set_viewport_scissor, PipelineRef};
use crate::render::passes::gbuffer::gbuffer_targets::GBUFFER_SAMPLED_SET_DESC;
use crate::render::resident::tables::bindless_texture_table::BINDLESS_TEXTURE_SET_DESC;
use crate::render::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;
use crate::render::resident::tables::instance_table::INSTANCE_SET_DESC;
use crate::render::Context;

use super::super::config::{OutlinePrimitiveDraw, OutlineSettings};
use super::super::resources::{OUTLINE_MASK_FORMAT, OUTLINE_MASK_SET_DESC};

/// 剪影掩码 pass push 长度 8B（width / height）。
pub(crate) const OUTLINE_MASK_PUSH_SIZE: u32 = 8;
/// 外轮廓合成 pass push 长度 32B（width / height / radius_px / occluded_alpha / color_rgb / pad）。
pub(crate) const OUTLINE_COMPOSITE_PUSH_SIZE: u32 = 32;

/// 剪影掩码写入管线配方（登记于 `ALL_PIPELINES`）。
pub(crate) static OUTLINE_MASK_PIPELINE: PipelineDesc = PipelineDesc {
    label: "outline_mask",
    shader: &shader_abi::OUTLINE_MASK,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[
        &BINDLESS_TEXTURE_SET_DESC,
        &FRAME_UNIFORM_SET_DESC,
        &INSTANCE_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
    ],
    push: Some(PushRange {
        stages: vk::ShaderStageFlags::FRAGMENT,
        size: OUTLINE_MASK_PUSH_SIZE,
    }),
    color_formats: &[OUTLINE_MASK_FORMAT],
    depth_format: None,
};

/// 全屏外轮廓合成管线配方（登记于 `ALL_PIPELINES`）。
pub(crate) static OUTLINE_COMPOSITE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "outline_composite",
    shader: &shader_abi::OUTLINE_COMPOSITE,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[&OUTLINE_MASK_SET_DESC],
    push: Some(PushRange {
        stages: vk::ShaderStageFlags::FRAGMENT,
        size: OUTLINE_COMPOSITE_PUSH_SIZE,
    }),
    color_formats: &[SWAPCHAIN_COLOR_FORMAT],
    depth_format: None,
};

#[must_use]
pub(crate) fn pack_outline_mask_push(extent: vk::Extent2D) -> [u8; OUTLINE_MASK_PUSH_SIZE as usize] {
    let mut out = [0u8; OUTLINE_MASK_PUSH_SIZE as usize];
    put_u32s(&mut out, 0, &[extent.width, extent.height]);
    out
}

#[must_use]
pub(crate) fn pack_outline_composite_push(
    extent: vk::Extent2D,
    settings: OutlineSettings,
) -> [u8; OUTLINE_COMPOSITE_PUSH_SIZE as usize] {
    let mut out = [0u8; OUTLINE_COMPOSITE_PUSH_SIZE as usize];
    put_u32s(&mut out, 0, &[extent.width, extent.height]);
    put_f32s(
        &mut out,
        8,
        &[
            settings.width_px,
            settings.occluded_alpha,
            settings.color_srgb[0],
            settings.color_srgb[1],
            settings.color_srgb[2],
            0.0,
        ],
    );
    out
}

/// 一帧选中描边录制束（无选中网格实体或开关关闭时为 `None`，跳过零开销）。
pub struct OutlineFrameDraw {
    pub mask_pipeline: PipelineRef,
    pub composite_pipeline: PipelineRef,
    pub mask_image: vk::Image,
    pub mask_view: vk::ImageView,
    pub mask_set: DescSet,
    pub primitives: Vec<OutlinePrimitiveDraw>,
    pub mask_push: [u8; OUTLINE_MASK_PUSH_SIZE as usize],
    pub composite_push: [u8; OUTLINE_COMPOSITE_PUSH_SIZE as usize],
    /// 选中图元世界包围盒投影后的保守硬件裁剪矩形（外扩描边半径+安全边），避免背景空白像素空跑邻域循环。
    pub composite_scissor: vk::Rect2D,
}

/// 将一组世界包围盒保守投影到帧缓冲像素空间，外扩 `pad_px + 4` 像素生成硬件 Scissor。
/// 若任意角点位于近平面之后（`clip.w <= 1e-4`）或数组为空，保守回退全屏以防裁切。
pub fn compute_outline_scissor(
    world_aabbs: &[([f32; 3], [f32; 3])],
    view_proj: Mat4,
    extent: vk::Extent2D,
    pad_px: f32,
) -> vk::Rect2D {
    let full = vk::Rect2D {
        offset: vk::Offset2D { x: 0, y: 0 },
        extent,
    };
    if world_aabbs.is_empty() || extent.width == 0 || extent.height == 0 {
        return full;
    }
    let w = extent.width as f32;
    let h = extent.height as f32;
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;

    for &(bmin, bmax) in world_aabbs {
        for xi in 0..2 {
            let x = if xi == 0 { bmin[0] } else { bmax[0] };
            for yi in 0..2 {
                let y = if yi == 0 { bmin[1] } else { bmax[1] };
                for zi in 0..2 {
                    let z = if zi == 0 { bmin[2] } else { bmax[2] };
                    let clip = view_proj * Vec4::new(x, y, z, 1.0);
                    if !clip.w.is_finite() || clip.w <= 1e-4 {
                        return full;
                    }
                    let inv_w = 1.0 / clip.w;
                    let ndc_x = clip.x * inv_w;
                    let ndc_y = clip.y * inv_w;
                    if !ndc_x.is_finite() || !ndc_y.is_finite() {
                        return full;
                    }
                    let px = (ndc_x * 0.5 + 0.5) * w;
                    let py = (0.5 - ndc_y * 0.5) * h;
                    min_x = min_x.min(px);
                    max_x = max_x.max(px);
                    min_y = min_y.min(py);
                    max_y = max_y.max(py);
                }
            }
        }
    }

    let pad = pad_px.clamp(1.0, 6.0).ceil() + 4.0;
    let x0 = (min_x - pad).floor().clamp(0.0, w) as i32;
    let y0 = (min_y - pad).floor().clamp(0.0, h) as i32;
    let x1 = (max_x + pad).ceil().clamp(0.0, w) as i32;
    let y1 = (max_y + pad).ceil().clamp(0.0, h) as i32;
    let rw = (x1 - x0).max(0) as u32;
    let rh = (y1 - y0).max(0) as u32;
    vk::Rect2D {
        offset: vk::Offset2D { x: x0, y: y0 },
        extent: vk::Extent2D {
            width: rw,
            height: rh,
        },
    }
}

impl OutlineFrameDraw {
    /// 第一步（`record_neighborhood_with` 之前）：清空剪影掩码、绘制全部选中图元、转只读供合成采样。
    pub fn record_mask(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        sets: [DescSet; 4],
        pool_buffers: (BufferHandle, BufferHandle),
        extent: vk::Extent2D,
    ) {
        if self.primitives.is_empty() {
            return;
        }
        let (vertex_buffer, index_buffer) = pool_buffers;
        unsafe {
            ImageBarrier::discard_to_color(
                self.mask_image,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            )
            .record(device, cb);

            let color_attachment = vk::RenderingAttachmentInfo::default()
                .image_view(self.mask_view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(vk::ClearValue {
                    color: vk::ClearColorValue {
                        float32: [0.0, 0.0, 0.0, 0.0],
                    },
                });
            let rendering_info = vk::RenderingInfo::default()
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D { x: 0, y: 0 },
                    extent,
                })
                .layer_count(1)
                .color_attachments(slice::from_ref(&color_attachment));

            device.cmd_begin_rendering(cb, &rendering_info);
            bind_graphics(device, cb, &self.mask_pipeline, &sets);
            set_viewport_scissor(device, cb, extent);
            device.cmd_bind_vertex_buffers(cb, 0, slice::from_ref(&vertex_buffer.raw()), &[0]);
            device.cmd_bind_index_buffer(cb, index_buffer.raw(), 0, vk::IndexType::UINT32);
            device.cmd_push_constants(
                cb,
                self.mask_pipeline.layout,
                vk::ShaderStageFlags::FRAGMENT,
                0,
                &self.mask_push,
            );
            for prim in &self.primitives {
                if prim.index_count == 0 {
                    continue;
                }
                device.cmd_draw_indexed(
                    cb,
                    prim.index_count,
                    1,
                    prim.first_index,
                    prim.vertex_base as i32,
                    prim.instance_slot,
                );
            }
            device.cmd_end_rendering(cb);

            ImageBarrier::color_to_sampled(self.mask_image).record(device, cb);
        }
    }

    /// 第二步（在已开启的 swapchain 动态渲染实例内、调试线与 UI 之前）：带硬件包围盒 Scissor 的外轮廓提取与混合。
    pub fn record_composite(&self, device: &Device, cb: vk::CommandBuffer, extent: vk::Extent2D) {
        if self.primitives.is_empty()
            || self.composite_scissor.extent.width == 0
            || self.composite_scissor.extent.height == 0
        {
            return;
        }
        let viewport = vk::Viewport {
            x: 0.0,
            y: 0.0,
            width: extent.width as f32,
            height: extent.height as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        unsafe {
            bind_graphics(device, cb, &self.composite_pipeline, &[self.mask_set]);
            device.cmd_set_viewport(cb, 0, slice::from_ref(&viewport));
            device.cmd_set_scissor(cb, 0, slice::from_ref(&self.composite_scissor));
            device.cmd_push_constants(
                cb,
                self.composite_pipeline.layout,
                vk::ShaderStageFlags::FRAGMENT,
                0,
                &self.composite_push,
            );
            device.cmd_draw(cb, 3, 1, 0, 0);
        }
    }
}

/// 剪影掩码写入管线句柄封装。
pub(crate) struct OutlineMaskPipeline {
    handle: PipelineHandle,
}

impl OutlineMaskPipeline {
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        Self::new_with(ctx, layouts, &ShaderOverrides::default())
    }

    pub(crate) fn new_with(
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
    ) -> Result<Self> {
        OUTLINE_MASK_PIPELINE.build_with(
            ctx,
            layouts,
            overrides.resolve(OUTLINE_MASK_PIPELINE.shader),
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
        let vertex_binding = scene_vertex_input_binding();
        let vertex_attributes = scene_vertex_input_attributes();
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
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(false)
            .depth_write_enable(false);
        // MAX 混合：前景可见（1.0）恒压过背面被挡（0.5），零绘制顺序闪烁。
        let blend_attachment = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::ONE)
            .dst_color_blend_factor(vk::BlendFactor::ONE)
            .color_blend_op(vk::BlendOp::MAX)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE)
            .alpha_blend_op(vk::BlendOp::MAX)
            .color_write_mask(vk::ColorComponentFlags::R)];
        let color_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_attachment);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic_info =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let mut rendering_info = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(OUTLINE_MASK_PIPELINE.color_formats)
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
            "选中描边剪影管线就绪: R8_UNORM + MAX 混合（双面 + MASK 裁切 + 反 Z 深度对比）"
        );
        Ok(Self {
            handle: PipelineHandle::new(device, layout, pipeline, OUTLINE_MASK_PIPELINE.sets),
        })
    }

    #[must_use]
    pub(crate) fn rec(&self) -> PipelineRef {
        self.handle.rec()
    }
}

/// 全屏外轮廓合成管线句柄封装。
pub(crate) struct OutlineCompositePipeline {
    handle: PipelineHandle,
}

impl OutlineCompositePipeline {
    pub(crate) fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        Self::new_with(ctx, layouts, &ShaderOverrides::default())
    }

    pub(crate) fn new_with(
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
    ) -> Result<Self> {
        OUTLINE_COMPOSITE_PIPELINE.build_with(
            ctx,
            layouts,
            overrides.resolve(OUTLINE_COMPOSITE_PIPELINE.shader),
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
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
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
            .color_attachment_formats(OUTLINE_COMPOSITE_PIPELINE.color_formats)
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
            "选中描边合成管线就绪: 全屏外轮廓提取（color {:?}，前景实亮 + 被挡半透，push 32B）",
            OUTLINE_COMPOSITE_PIPELINE.color_formats
        );
        Ok(Self {
            handle: PipelineHandle::new(
                device,
                layout,
                pipeline,
                OUTLINE_COMPOSITE_PIPELINE.sets,
            ),
        })
    }

    #[must_use]
    pub(crate) fn rec(&self) -> PipelineRef {
        self.handle.rec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{
        camera::{CameraProjection, PerspectiveProjection},
        math::Vec3,
        transform::components::Transform,
    };

    #[test]
    fn compute_outline_scissor_tightens_centered_object_and_falls_back_near_camera() {
        let extent = vk::Extent2D {
            width: 1600,
            height: 900,
        };
        let proj = PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_4,
            aspect_ratio: 1600.0 / 900.0,
            near: 0.1,
            ..Default::default()
        }
        .get_clip_from_view();
        let view = Transform::from_xyz(0.0, 0.0, 10.0)
            .looking_at(Vec3::ZERO, Vec3::Y)
            .compute_affine()
            .inverse();
        let vp = proj * view;

        // 中心 1×1×1 物体：硬件裁剪矩形应显著小于全屏且居中包裹
        let tight = compute_outline_scissor(&[([-0.5, -0.5, -0.5], [0.5, 0.5, 0.5])], vp, extent, 2.5);
        assert!(tight.extent.width > 50 && tight.extent.width < 500);
        assert!(tight.extent.height > 50 && tight.extent.height < 500);
        let cx = tight.offset.x + (tight.extent.width / 2) as i32;
        let cy = tight.offset.y + (tight.extent.height / 2) as i32;
        assert!((cx - 800).abs() <= 4 && (cy - 450).abs() <= 4);

        // 跨越相机近平面的大包围盒：必须保守回退全屏，绝不误裁
        let near_cross =
            compute_outline_scissor(&[([-2.0, -2.0, -2.0], [2.0, 2.0, 12.0])], vp, extent, 2.5);
        assert_eq!(near_cross.offset, vk::Offset2D { x: 0, y: 0 });
        assert_eq!(near_cross.extent, extent);
    }
}
