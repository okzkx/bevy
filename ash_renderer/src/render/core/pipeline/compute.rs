//! compute 管线：按布局配方建单入口 compute 管线并持有，录制用的句柄见
//! `record::compute`。

use std::collections::HashSet;

use ash::{vk, Device};

use crate::common::error::{Result, VulkanError};
use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayouts;
use crate::render::core::binding::shader_overrides::{ShaderOverrides, ShaderSource};
use crate::render::core::device::context::Context;
use crate::render::core::record::compute::ComputeHandles;

/// 单入口 compute 管线 + pipeline layout。set layouts 是借用（归各自持有方
/// 拆），Drop 只拆管线与 layout。
pub struct ComputePipeline {
    device: Device,
    handles: ComputeHandles,
}

impl ComputePipeline {
    /// 按配方建单入口 compute 管线（默认使用编译期内嵌着色器）。
    ///
    /// # Errors
    /// 配方对账不过、入口不是一个，或 layout / module / pipeline 任一创建失败。
    pub(crate) fn new(ctx: &Context, desc: &PipelineDesc, layouts: &SetLayouts) -> Result<Self> {
        Self::new_with_source(ctx, desc, layouts, ShaderSource::Builtin(desc.shader))
    }

    /// 按配方与运行期覆盖层建单入口 compute 管线。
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
        desc.build_with(ctx, layouts, shader, |layout, stages| {
            let &[stage] = stages else {
                return Err(VulkanError::Init(format!(
                    "compute 管线 {} 须恰好一个入口",
                    desc.label
                )));
            };
            let info = vk::ComputePipelineCreateInfo::default()
                .stage(stage)
                .layout(layout);
            match unsafe {
                ctx.device
                    .create_compute_pipelines(vk::PipelineCache::null(), &[info], None)
            } {
                Ok(mut pipelines) => pipelines
                    .pop()
                    .map(|pipeline| {
                        ctx.name_object(pipeline, &format!("pipeline: {}", desc.label));
                        Self {
                            device: ctx.device.clone(),
                            handles: ComputeHandles {
                                pipeline,
                                layout,
                                sets: desc.sets,
                            },
                        }
                    })
                    .ok_or_else(|| {
                        VulkanError::Init(format!(
                            "compute 管线 {} 创建成功却未返回句柄",
                            desc.label
                        ))
                    }),
                Err((pipelines, e)) => {
                    for p in pipelines {
                        unsafe { ctx.device.destroy_pipeline(p, None) };
                    }
                    Err(e.into())
                }
            }
        })
    }

    /// 录制句柄（Draw 输入束的素材）。
    #[must_use]
    pub fn handles(&self) -> ComputeHandles {
        self.handles
    }
}

impl Drop for ComputePipeline {
    fn drop(&mut self) {
        // 不等 GPU：退出时 teardown_vulkan 的 device_wait_idle 先于一切资源 Drop。
        // 先拆管线再拆 layout。
        unsafe {
            self.device.destroy_pipeline(self.handles.pipeline, None);
            self.device
                .destroy_pipeline_layout(self.handles.layout, None);
        }
    }
}
