//! 跨层桥接钩子与只读句柄包：
//! - [`GpuRayPickHook`] / [`LocalLightLookupHook`]：由驱动层在启动时挂入骨架实现，使 `scene`
//!   层无需直接依赖 `ray_tracing` 或 `lighting` 骨架通道；
//! - [`ProbeGBufferTargets`]：供远程/驱动层把 GBuffer 与分辨率传给皮肤层 `gi` 探针，消除皮肤对骨架的直接依赖；
//! - [`LayoutContractRegistry`]：供顶层装配处注册全仓管线/描述符集契约切片，供远程 `layout_contract` 只读查询。

use ash::vk;
use bevy::math::Vec3;
use bevy::prelude::{Resource, World};

use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayoutDesc;
use crate::render::core::port_error::PortError;

/// 硬件 TLAS 单射线命中结果（不透明与镂空裁切实例）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuRayPickHit {
    pub instance_slot: u32,
    pub primitive: u32,
    pub distance: f32,
    pub world_pos: Vec3,
    pub front_face: bool,
}

/// 硬件单射线拾取三态结论：明确区分「正常执行但未命中」与「硬件光追不可用（须走 CPU 兜底）」。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GpuRayPickOutcome {
    Hit(GpuRayPickHit),
    Miss,
    Unavailable,
}

/// 硬件单射线拾取桥接钩子（由驱动层挂入骨架 `ray_tracing_port::gpu_ray_pick`；缺席时返回 `Unavailable`）。
#[derive(Resource, Clone, Copy)]
pub struct GpuRayPickHook(
    pub fn(&mut World, Vec3, Vec3, f32, f32) -> Result<GpuRayPickOutcome, PortError>,
);

/// 局部光源槽位位置与半径查询钩子（由驱动层挂入骨架 `LightingGpu` 查表；返回 `(世界位置, 作用半径)`）。
#[derive(Resource, Clone, Copy)]
pub struct LocalLightLookupHook(pub fn(&World, u32) -> Option<(Vec3, f32)>);

/// 供皮肤层调试探针（如 `gi_estimate_probe`）读取单像素 G-buffer 目标的只读句柄包。
#[derive(Clone, Copy, Debug)]
pub struct ProbeGBufferTargets {
    pub extent: vk::Extent2D,
    pub normal: vk::Image,
    pub albedo: vk::Image,
    pub matparam: vk::Image,
    pub hdr: vk::Image,
}

/// 全仓管线配方与描述符集布局契约只读登记表（由顶层驱动装配注册，远程 `layout_contract` 读取）。
#[derive(Resource, Clone, Copy)]
pub struct LayoutContractRegistry {
    pub pipelines: &'static [&'static PipelineDesc],
    pub sets: &'static [&'static SetLayoutDesc],
}
