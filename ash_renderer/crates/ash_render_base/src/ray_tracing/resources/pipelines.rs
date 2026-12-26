//! 光线求交描述符集声明与三条 compute 管线（`tlas_build` / `ray_debug` / `ray_pick`）。
//!
//! 描述符集按生命周期与分辨率相关性拆分为三套：
//! - [`RAY_SCENE_SET_DESC`]（b0 TLAS / b1 顶点池 / b2 索引池）：分辨率无关，GI、RT 阴影与调试图共用；
//! - [`RAY_DEBUG_SET_DESC`]（b0 RGBA16F 调试图 / b1 8B 统计缓冲）：仅调试视图按需懒分配；
//! - [`RAY_PICK_SET_DESC`]（b0 32B 拾取结果）：仅单射线拾取按需懒分配。

use ash::vk;
use bevy::log::info;

use ash_render_core::error::Result;
use ash_render_core::core::binding::pipeline_layout::PipelineDesc;
use ash_render_core::core::binding::set_layout::{
    BindingDesc, DescKind, SetLayoutDesc, SetLayouts,
};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::compute::ComputePipeline;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::core::record::compute::ComputeHandles;
use ash_render_core::resident::tables::bindless_texture_table::BINDLESS_TEXTURE_SET_DESC;
use ash_render_core::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;
use ash_render_core::resident::tables::instance_table::INSTANCE_SET_DESC;

const COMPUTE: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;

/// 场景求交描述符集真源收在底座 `shared_layouts`。
pub(crate) use ash_render_core::core::binding::shared_layouts::RAY_SCENE_SET_DESC;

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
pub(crate) static TLAS_BUILD_PIPELINE: PipelineDesc = PipelineDesc::compute(
    "tlas_build",
    "tlas_build",
    &[&INSTANCE_SET_DESC],
    TLAS_BUILD_PUSH_SIZE,
);

/// 调试图（set0 实例表 / set1 帧 UBO / set2 场景求交集 / set3 调试目标集 + 16B push）。
pub(crate) static RAY_DEBUG_PIPELINE: PipelineDesc = PipelineDesc::compute(
    "ray_debug",
    "ray_debug",
    &[
        &INSTANCE_SET_DESC,
        &FRAME_UNIFORM_SET_DESC,
        &RAY_SCENE_SET_DESC,
        &RAY_DEBUG_SET_DESC,
    ],
    RAY_DEBUG_PUSH_SIZE,
);

/// 单射线精确拾取（set0 实例表 / set1 bindless 贴图 / set2 场景求交集 / set3 拾取输出 + 32B push）。
pub(crate) static RAY_PICK_PIPELINE: PipelineDesc = PipelineDesc::compute(
    "ray_pick",
    "ray_pick",
    &[
        &INSTANCE_SET_DESC,
        &BINDLESS_TEXTURE_SET_DESC,
        &RAY_SCENE_SET_DESC,
        &RAY_PICK_SET_DESC,
    ],
    RAY_PICK_PUSH_SIZE,
);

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
    pub fn new(ctx: &Context, layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        let tlas_build = ComputePipeline::new(ctx, &TLAS_BUILD_PIPELINE, layouts, shaders)?;
        let ray_debug = ComputePipeline::new(ctx, &RAY_DEBUG_PIPELINE, layouts, shaders)?;
        let ray_pick = ComputePipeline::new(ctx, &RAY_PICK_PIPELINE, layouts, shaders)?;
        info!(
            "光线求交管线就绪: tlas_build（set0 + 8B push）+ ray_debug（set0..set3 + 16B push）+ ray_pick（单射线拾取）"
        );
        Ok(Self {
            tlas_build,
            ray_debug,
            ray_pick,
        })
    }

    pub(crate) fn reload_if_affected(&mut self, reloader: &mut PipelineReloader<'_>) -> Result<()> {
        reloader.compute(&mut self.tlas_build, &TLAS_BUILD_PIPELINE)?;
        reloader.compute(&mut self.ray_debug, &RAY_DEBUG_PIPELINE)?;
        reloader.compute(&mut self.ray_pick, &RAY_PICK_PIPELINE)?;
        Ok(())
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
