//! 全屏管线骨架：没有顶点输入（VS 用 `vertex_index` 生成盖满视口的三角形）、
//! 没有深度、不混合、单颜色附件、动态 viewport/scissor。合成、tonemap、Bloom、
//! SMAA 各自传入布局配方复用它；录全屏 pass 见 `record::fullscreen`。

use std::collections::HashSet;

use ash::vk;
use bevy::log::info;

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayouts;
use crate::render::core::binding::shader_overrides::{ShaderOverrides, ShaderSource};
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::graphics::{create_graphics_pipeline, PipelineHandle};
use crate::render::core::record::graphics::PipelineRef;

/// 全屏管线 + pipeline layout（dynamic rendering 形态）。
#[derive(bevy::prelude::Resource)]
pub struct FullscreenPipeline {
    handle: PipelineHandle,
}

impl FullscreenPipeline {
    /// 按配方建管线（默认使用编译期内嵌着色器）。
    ///
    /// # Errors
    /// 配方对账不过，或 layout / shader module / pipeline 任一创建失败。
    pub(crate) fn new(ctx: &Context, desc: &PipelineDesc, layouts: &SetLayouts) -> Result<Self> {
        Self::new_with_source(ctx, desc, layouts, ShaderSource::Builtin(desc.shader))
    }

    /// 按配方与运行期覆盖层建全屏管线。
    pub(crate) fn new_with(
        ctx: &Context,
        desc: &PipelineDesc,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
    ) -> Result<Self> {
        Self::new_with_source(ctx, desc, layouts, overrides.resolve(desc.shader))
    }

    /// 命中脏集合时在已排空 GPU 的前提下原位重建管线并登记标签。
    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        desc: &PipelineDesc,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        if dirty.contains(desc.shader.name) {
            *self = Self::new_with(ctx, desc, layouts, overrides)?;
            rebuilt.push(desc.label);
        }
        Ok(())
    }

    fn new_with_source(
        ctx: &Context,
        desc: &PipelineDesc,
        layouts: &SetLayouts,
        shader: ShaderSource<'_>,
    ) -> Result<Self> {
        desc.build_with(ctx, layouts, shader, |layout, stages| unsafe {
            Self::create_pipeline(ctx, desc, layout, stages)
        })
    }

    /// 管线状态装配。
    ///
    /// # Safety
    /// `layout` 与 `stages` 里的 module 须为合法句柄。
    unsafe fn create_pipeline(
        ctx: &Context,
        desc: &PipelineDesc,
        layout: vk::PipelineLayout,
        stages: &[vk::PipelineShaderStageCreateInfo<'_>],
    ) -> Result<Self> {
        let device = &ctx.device;
        // 无顶点输入：pVertexInputState 不能为 NULL（VUID-pStages-02097），
        // 空绑定/空属性的全顶点输入状态即"无顶点"的合法表达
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
        // 无深度附件：深度测试/写全关（配方不声明深度格式，VUID-08914）
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default();
        let blend_attachment = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(false)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let color_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_attachment);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic_info =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let mut rendering_info = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(desc.color_formats)
            // 配方要么不声明深度（UNDEFINED），要么与实例深度附件同格式——
            // 与图形管线同一条声明纪律（VUID-08913/08914）。
            .depth_attachment_format(desc.depth_format.unwrap_or(vk::Format::UNDEFINED));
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
            "全屏管线 {} 就绪: color {:?}（无顶点输入全屏三角形 / 无深度 / 无混合，动态 viewport）",
            desc.label, desc.color_formats
        );
        Ok(Self {
            handle: PipelineHandle::named(ctx, desc, layout, pipeline),
        })
    }

    /// 录制句柄（帧输入束携带）。
    #[must_use]
    pub(crate) fn rec(&self) -> PipelineRef {
        self.handle.rec()
    }
}
