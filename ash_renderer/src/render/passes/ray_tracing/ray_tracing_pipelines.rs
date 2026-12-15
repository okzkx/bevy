use ash::vk;
use bevy::log::info;

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::{
    stages, BindingDesc, DescKind, SetLayoutDesc, SetLayouts,
};
use crate::render::core::binding::shader_abi;
use crate::render::core::pipeline::compute::ComputePipeline;
use crate::render::core::record::compute::ComputeHandles;
use crate::render::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;
use crate::render::resident::tables::instance_table::INSTANCE_SET_DESC;
use crate::render::Context;

const COMPUTE: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;
const FRAGMENT: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;

/// 光线求交描述符集：b0 TLAS / b1 顶点池 / b2 索引池（compute+片元共享）/ b3 调试图 / b4 统计。
pub(crate) static RAY_TRACING_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ray_tracing",
    &[
        BindingDesc::new(0, DescKind::AccelerationStructure, stages(&[COMPUTE, FRAGMENT])),
        BindingDesc::new(1, DescKind::StorageBuffer, stages(&[COMPUTE, FRAGMENT])),
        BindingDesc::new(2, DescKind::StorageBuffer, stages(&[COMPUTE, FRAGMENT])),
        BindingDesc::new(3, DescKind::StorageImage, COMPUTE),
        BindingDesc::new(4, DescKind::StorageBuffer, COMPUTE),
    ],
);

/// TLAS 实例数组组装（set2 单集 + 4B push count）。
pub(crate) static TLAS_BUILD_PIPELINE: PipelineDesc = PipelineDesc {
    label: "tlas_build",
    shader: &shader_abi::TLAS_BUILD,
    entries: &[c"cs_main"],
    sets: &[&INSTANCE_SET_DESC],
    push: Some(PushRange {
        stages: COMPUTE,
        size: TLAS_BUILD_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// 调试图（set0 实例表 / set1 帧 UBO / set2 光线求交集 + 16B push）。
pub(crate) static RAY_DEBUG_PIPELINE: PipelineDesc = PipelineDesc {
    label: "ray_debug",
    shader: &shader_abi::RAY_DEBUG,
    entries: &[c"cs_main"],
    sets: &[
        &INSTANCE_SET_DESC,
        &FRAME_UNIFORM_SET_DESC,
        &RAY_TRACING_SET_DESC,
    ],
    push: Some(PushRange {
        stages: COMPUTE,
        size: RAY_DEBUG_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// TLAS 组装的 push 字节：count（u32）+ mask_alpha_test（u32）。
pub const TLAS_BUILD_PUSH_SIZE: u32 = 8;
/// 调试图的 push 字节：width / height / view / pad。
pub const RAY_DEBUG_PUSH_SIZE: u32 = 16;

/// 两条光线求交 compute 管线的持有者（进程级）。
#[derive(bevy::prelude::Resource)]
pub struct RayTracingPipelines {
    tlas_build: ComputePipeline,
    ray_debug: ComputePipeline,
}

impl RayTracingPipelines {
    /// # Errors
    /// 配方对账不过或管线创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        let tlas_build = ComputePipeline::new(ctx, &TLAS_BUILD_PIPELINE, layouts)?;
        let ray_debug = ComputePipeline::new(ctx, &RAY_DEBUG_PIPELINE, layouts)?;
        info!("光线求交管线就绪: tlas_build（set2 + 8B push）+ ray_debug（set0/set1/set2 + 16B push）");
        Ok(Self {
            tlas_build,
            ray_debug,
        })
    }

    #[must_use]
    pub fn tlas_build(&self) -> ComputeHandles {
        self.tlas_build.handles()
    }

    #[must_use]
    pub fn ray_debug(&self) -> ComputeHandles {
        self.ray_debug.handles()
    }
}
