//! 光线求交运行时自治包：收拢可选三件套 `RayTracingPipelines` + `RayTracingTargets` +
//! `RayScene`，用结构体字段声明序锁定拆除顺序（pipelines → targets → ray）。

use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{DescSet, SetLayout, SetLayouts};
use crate::render::core::device::context::Context;
use crate::render::ray_tracing::RayScene;

use super::ray_tracing_pipelines::RayTracingPipelines;
use super::ray_tracing_targets::RayTracingTargets;

/// 光线求交初始化阶段 A 产物（设备支持时才存在）。
pub struct RayTracingStage {
    ray: RayScene,
    targets: RayTracingTargets,
}

impl RayTracingStage {
    /// 阶段 A：设备支持求交时建 `RayScene` + `RayTracingTargets`；不支持返回 `Ok(None)`。
    pub fn try_new(ctx: &Context, extent: vk::Extent2D) -> Result<Option<Self>> {
        let Some(ray) = RayScene::new(ctx)? else {
            return Ok(None);
        };
        let targets = RayTracingTargets::new(ctx, extent)?;
        Ok(Some(Self { ray, targets }))
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        self.targets.set_layout()
    }

    /// 阶段 B：接入 `SetLayouts` 建两条 compute 管线，产出单资源 [`RayTracingGpu`]。
    pub fn finish(self, ctx: &Context, set_layouts: &SetLayouts) -> Result<RayTracingGpu> {
        let pipelines = RayTracingPipelines::new(ctx, set_layouts)?;
        Ok(RayTracingGpu {
            pipelines,
            targets: self.targets,
            ray: self.ray,
        })
    }
}

/// 光线求交自治 GPU 运行时资源（仅在设备支持求交时插入 World）。
///
/// 字段声明顺序即 `Drop` 顺序：先拆 `pipelines`，再拆 `targets`，最后拆 `ray`（BLAS/TLAS）。
#[derive(Resource)]
pub struct RayTracingGpu {
    pipelines: RayTracingPipelines,
    targets: RayTracingTargets,
    ray: RayScene,
}

impl RayTracingGpu {
    /// 窗口 resize 时重建调试图（幂等）。
    pub fn resize(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.targets.rebuild(ctx, extent)
    }

    /// 供 GI estimation 取当前槽光线求交描述符集（未绑定时返回 `None`）。
    #[must_use]
    pub fn ready_set(&self, slot: usize) -> Option<DescSet> {
        self.targets
            .bindings_ready()
            .then(|| self.targets.set(slot))
    }

    /// 供上传链维护 BLAS 注册表。
    pub fn ray_mut(&mut self) -> &mut RayScene {
        &mut self.ray
    }

    /// 帧备料期内部拆字段借用。
    pub(crate) fn prepare_parts_mut(
        &mut self,
    ) -> (&mut RayScene, &mut RayTracingTargets, &RayTracingPipelines) {
        (&mut self.ray, &mut self.targets, &self.pipelines)
    }

    pub(super) fn ray(&self) -> &RayScene {
        &self.ray
    }

    pub(super) fn targets(&self) -> &RayTracingTargets {
        &self.targets
    }

    pub(super) fn targets_mut(&mut self) -> &mut RayTracingTargets {
        &mut self.targets
    }
}
