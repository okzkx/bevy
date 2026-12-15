//! 图形管线句柄对：pipeline + pipeline layout + 所属 device，Drop 统一销毁。
//! 各管线类型（场景/全屏/overlay/shadow）只负责建链，持有与拆除收在这里。

use ash::{vk, Device};

use crate::common::error::{Result, VulkanError};
use crate::render::core::asset::mesh_convert::VERTEX_STRIDE;
use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayoutDesc;
use crate::render::core::device::context::Context;
use crate::render::core::record::graphics::PipelineRef;

/// 标准 36B 场景网格顶点绑定描述（binding 0，逐顶点输入，步长 = [`VERTEX_STRIDE`]）。
pub(crate) fn scene_vertex_input_binding() -> [vk::VertexInputBindingDescription; 1] {
    [vk::VertexInputBindingDescription::default()
        .binding(0)
        .stride(VERTEX_STRIDE as u32)
        .input_rate(vk::VertexInputRate::VERTEX)]
}

/// 标准 36B 场景网格 4 属性布局（location 0..3 = pos 12B / normal 12B / uv 8B / color 4B），
/// 与 `mesh_convert.rs` 打包及 G-buffer / 透明前向管线同源。
pub(crate) fn scene_vertex_input_attributes() -> [vk::VertexInputAttributeDescription; 4] {
    [
        vk::VertexInputAttributeDescription::default()
            .location(0)
            .binding(0)
            .format(vk::Format::R32G32B32_SFLOAT)
            .offset(0),
        vk::VertexInputAttributeDescription::default()
            .location(1)
            .binding(0)
            .format(vk::Format::R32G32B32_SFLOAT)
            .offset(12),
        vk::VertexInputAttributeDescription::default()
            .location(2)
            .binding(0)
            .format(vk::Format::R32G32_SFLOAT)
            .offset(24),
        vk::VertexInputAttributeDescription::default()
            .location(3)
            .binding(0)
            .format(vk::Format::R8G8B8A8_UNORM)
            .offset(32),
    ]
}

/// 建单条图形管线；失败时回收驱动半建返回的句柄。
pub(crate) fn create_graphics_pipeline(
    device: &Device,
    info: &vk::GraphicsPipelineCreateInfo<'_>,
) -> Result<vk::Pipeline> {
    match unsafe { device.create_graphics_pipelines(vk::PipelineCache::null(), &[*info], None) } {
        Ok(mut pipelines) => pipelines
            .pop()
            .ok_or_else(|| VulkanError::Init("单条 graphics pipeline 创建未返回句柄".into())),
        Err((pipelines, error)) => {
            unsafe {
                for pipeline in pipelines {
                    if pipeline != vk::Pipeline::null() {
                        device.destroy_pipeline(pipeline, None);
                    }
                }
            }
            Err(VulkanError::Vk(error))
        }
    }
}

/// 一条已建成的图形管线及其 layout（独占所有权，Drop 销毁两者）。
pub(crate) struct PipelineHandle {
    device: Device,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    /// 预期的 set 声明序列（建管线时从配方抄入；绑定序校验用）。
    sets: &'static [&'static SetLayoutDesc],
}

impl PipelineHandle {
    /// 接管刚建成的 `layout` + `pipeline`（此后由本对象负责销毁）。
    pub(crate) fn new(
        device: &Device,
        layout: vk::PipelineLayout,
        pipeline: vk::Pipeline,
        sets: &'static [&'static SetLayoutDesc],
    ) -> Self {
        Self {
            device: device.clone(),
            layout,
            pipeline,
            sets,
        }
    }

    /// 接管刚建成的 `layout` + `pipeline` 并统一挂 Vulkan 调试名（`pipeline: <label>`）。
    pub(crate) fn named(
        ctx: &Context,
        desc: &PipelineDesc,
        layout: vk::PipelineLayout,
        pipeline: vk::Pipeline,
    ) -> Self {
        ctx.name_object(pipeline, &format!("pipeline: {}", desc.label));
        Self::new(&ctx.device, layout, pipeline, desc.sets)
    }

    /// 录制句柄（帧输入束携带；绑定序校验随行）。
    #[must_use]
    pub fn rec(&self) -> PipelineRef {
        PipelineRef {
            pipeline: self.pipeline,
            layout: self.layout,
            sets: self.sets,
        }
    }
}

impl Drop for PipelineHandle {
    fn drop(&mut self) {
        // 不等 GPU：退出时 teardown_vulkan 的 device_wait_idle 先行。pipeline 先于 layout
        //（引用方向），layout 先于它借用的 set layouts（归各资源族，拆除序由 host 的
        // remove_resource 顺序保证）
        unsafe {
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_pipeline_layout(self.layout, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_vertex_input_matches_36b_four_attribute_contract() {
        let binding = scene_vertex_input_binding();
        assert_eq!(binding[0].stride, 36);
        assert_eq!(binding[0].stride as u64, VERTEX_STRIDE);

        let attrs = scene_vertex_input_attributes();
        assert_eq!(attrs[0].offset, 0);
        assert_eq!(attrs[1].offset, 12);
        assert_eq!(attrs[2].offset, 24);
        assert_eq!(attrs[3].offset, 32);
        assert_eq!(attrs[3].format, vk::Format::R8G8B8A8_UNORM);
    }
}
