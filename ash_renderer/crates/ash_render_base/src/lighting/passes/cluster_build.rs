//! `cluster_build` compute 管线与单帧录制束：计算每个 3D 视锥簇的光源索引列表。

use std::collections::HashSet;

use ash::{vk, Device};
use bevy::log::info;

use ash_render_core::error::Result;
use ash_render_core::core::binding::pipeline_layout::PipelineDesc;
use ash_render_core::core::binding::set_layout::{DescSet, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::compute::ComputePipeline;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff};

use super::super::config::ClusterGrid;
use super::super::resources::LIGHT_CLUSTER_SET_DESC;

pub(crate) static CLUSTER_BUILD_PIPELINE: PipelineDesc = PipelineDesc {
    label: "cluster_build",
    shader: "cluster_build",
    entries: &[c"cs_main"],
    sets: &[&LIGHT_CLUSTER_SET_DESC],
    push: None,
    color_formats: &[],
    depth_format: None,
};

/// `cluster_build` 的一次 dispatch。
#[derive(Clone, Copy)]
pub struct ClusterBuildDraw {
    pub pass: ComputeHandles,
    pub groups: u32,
}

/// `cluster_build` compute 管线：只绑光源分簇集，没有 push（参数都在 b0）。
pub struct ClusterBuildPass {
    pipeline: ComputePipeline,
}

impl ClusterBuildPass {
    /// # Errors
    /// 配方对账不过，或 shader module / layout / pipeline 任一创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        let pipeline = ComputePipeline::new(ctx, &CLUSTER_BUILD_PIPELINE, layouts, shaders)?;
        info!("cluster_build compute 就绪（光源分簇单集）");
        Ok(Self { pipeline })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        shaders: &ShaderLibrary,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.pipeline.reload_if_affected(
            ctx,
            &CLUSTER_BUILD_PIPELINE,
            layouts,
            shaders,
            dirty,
            rebuilt,
        )
    }

    /// 每线程组 64 格。
    #[must_use]
    pub fn draw(&self, grid: ClusterGrid) -> ClusterBuildDraw {
        ClusterBuildDraw {
            pass: self.pipeline.handles(),
            groups: grid.cluster_count().div_ceil(64),
        }
    }
}

impl ClusterBuildDraw {
    /// 录制 `cluster_build`；自带屏障保证后续合成与透明片元着色器读到新列表。
    pub(crate) fn record(
        &self,
        device: &Device,
        command_buffer: vk::CommandBuffer,
        cluster_set: DescSet,
    ) {
        unsafe {
            self.pass.record(
                device,
                command_buffer,
                &[cluster_set],
                &[],
                self.groups,
                Handoff::ComputeFragmentRead,
            );
        }
    }
}

/// 一帧光源分簇的录制输入（`draw_frame` 组装，`record_frame` 消费）。
pub struct ClusterFrameDraw {
    /// `cluster_build` dispatch（空场为 `None`：没东西要画，不用算光源列表）。
    pub build: Option<ClusterBuildDraw>,
    /// 光源分簇集（collect / 合成 / 透明前向恒绑）。
    pub set: DescSet,
}

impl ClusterFrameDraw {
    /// ② 段：光源列表必须在合成和透明前向之前算好（空场跳过）。
    pub(crate) fn record_build(&self, device: &Device, command_buffer: vk::CommandBuffer) {
        if let Some(build) = &self.build {
            build.record(device, command_buffer, self.set);
        }
    }
}
