//! 光线求交描述符集声明与两条 compute 管线（`tlas_build` + `ray_debug`）。
//!
//! 描述符集按生命周期与分辨率相关性拆分为两套：
//! - [`RAY_SCENE_SET_DESC`]（b0 TLAS / b1 顶点池 / b2 索引池）：分辨率无关，GI、RT 阴影与调试图共用，
//!   窗口 resize 时完全不重建、不断链；
//! - [`RAY_DEBUG_SET_DESC`]（b0 RGBA16F 调试图 / b1 8B 统计缓冲）：仅 `ray_debug` 使用，按需懒分配。

use std::collections::HashSet;

use ash::vk;
use bevy::log::info;

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::{
    stages, BindingDesc, DescKind, SetLayoutDesc, SetLayouts,
};
use crate::render::core::binding::shader_abi;
use crate::render::core::binding::shader_overrides::ShaderOverrides;
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::compute::ComputePipeline;
use crate::render::core::record::compute::ComputeHandles;
use crate::render::resident::tables::bindless_texture_table::BINDLESS_TEXTURE_SET_DESC;
use crate::render::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;
use crate::render::resident::tables::instance_table::INSTANCE_SET_DESC;

const COMPUTE: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;
const FRAGMENT: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;

/// 场景求交描述符集（分辨率无关）：b0 TLAS / b1 顶点池 / b2 索引池（compute + fragment 共享）。
pub(crate) static RAY_SCENE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ray_scene",
    &[
        BindingDesc::new(
            0,
            DescKind::AccelerationStructure,
            stages(&[COMPUTE, FRAGMENT]),
        ),
        BindingDesc::new(1, DescKind::StorageBuffer, stages(&[COMPUTE, FRAGMENT])),
        BindingDesc::new(2, DescKind::StorageBuffer, stages(&[COMPUTE, FRAGMENT])),
    ],
);

/// 光追调试视图描述符集（按需懒分配）：b0 RGBA16F 调试图 / b1 8B 原子统计缓冲。
pub(crate) static RAY_DEBUG_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ray_debug",
    &[
        BindingDesc::new(0, DescKind::StorageImage, COMPUTE),
        BindingDesc::new(1, DescKind::StorageBuffer, COMPUTE),
    ],
);

/// 单射线场景拾取输出描述符集（按需懒分配）：b0 32B 宿主可读结果缓冲。
pub(crate) static RAY_PICK_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ray_pick",
    &[BindingDesc::new(0, DescKind::StorageBuffer, COMPUTE)],
);

/// TLAS 实例数组组装（set0 实例表 + 8B push）。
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

/// 调试图（set0 实例表 / set1 帧 UBO / set2 场景求交集 / set3 调试目标集 + 16B push）。
pub(crate) static RAY_DEBUG_PIPELINE: PipelineDesc = PipelineDesc {
    label: "ray_debug",
    shader: &shader_abi::RAY_DEBUG,
    entries: &[c"cs_main"],
    sets: &[
        &INSTANCE_SET_DESC,
        &FRAME_UNIFORM_SET_DESC,
        &RAY_SCENE_SET_DESC,
        &RAY_DEBUG_SET_DESC,
    ],
    push: Some(PushRange {
        stages: COMPUTE,
        size: RAY_DEBUG_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// 单射线精确拾取（set0 实例表 / set1 bindless 贴图 / set2 场景求交集 / set3 拾取输出 + 32B push）。
pub(crate) static RAY_PICK_PIPELINE: PipelineDesc = PipelineDesc {
    label: "ray_pick",
    shader: &shader_abi::RAY_PICK,
    entries: &[c"cs_main"],
    sets: &[
        &INSTANCE_SET_DESC,
        &BINDLESS_TEXTURE_SET_DESC,
        &RAY_SCENE_SET_DESC,
        &RAY_PICK_SET_DESC,
    ],
    push: Some(PushRange {
        stages: COMPUTE,
        size: RAY_PICK_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// TLAS 组装的 push 字节：count（u32）+ mask_alpha_test（u32）。
pub const TLAS_BUILD_PUSH_SIZE: u32 = 8;
/// 调试图的 push 字节：width / height / view / pad。
pub const RAY_DEBUG_PUSH_SIZE: u32 = 16;
/// 单射线拾取的 push 字节：origin_tmin（vec4f）+ dir_tmax（vec4f）。
pub const RAY_PICK_PUSH_SIZE: u32 = 32;

/// 三条光线求交 compute 管线的持有者（进程级）。
pub struct RayTracingPipelines {
    tlas_build: ComputePipeline,
    ray_debug: ComputePipeline,
    ray_pick: ComputePipeline,
}

impl RayTracingPipelines {
    /// # Errors
    /// 配方对账不过或管线创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        let tlas_build = ComputePipeline::new(ctx, &TLAS_BUILD_PIPELINE, layouts)?;
        let ray_debug = ComputePipeline::new(ctx, &RAY_DEBUG_PIPELINE, layouts)?;
        let ray_pick = ComputePipeline::new(ctx, &RAY_PICK_PIPELINE, layouts)?;
        info!(
            "光线求交管线就绪: tlas_build（set0 + 8B push）+ ray_debug（set0..set3 + 16B push）+ ray_pick（单射线拾取）"
        );
        Ok(Self {
            tlas_build,
            ray_debug,
            ray_pick,
        })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        overrides: &ShaderOverrides,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.tlas_build.reload_if_affected(
            ctx,
            &TLAS_BUILD_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.ray_debug.reload_if_affected(
            ctx,
            &RAY_DEBUG_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )?;
        self.ray_pick.reload_if_affected(
            ctx,
            &RAY_PICK_PIPELINE,
            layouts,
            overrides,
            dirty,
            rebuilt,
        )
    }

    #[must_use]
    pub fn tlas_build(&self) -> ComputeHandles {
        self.tlas_build.handles()
    }

    #[must_use]
    pub fn ray_debug(&self) -> ComputeHandles {
        self.ray_debug.handles()
    }

    #[must_use]
    pub fn ray_pick(&self) -> ComputeHandles {
        self.ray_pick.handles()
    }
}
