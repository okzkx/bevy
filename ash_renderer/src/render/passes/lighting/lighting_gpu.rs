//! 延迟光照与光源分簇运行时自治包：收拢 `CompositePipeline` + `ClusterBuildPass` +
//! `LightClusterTable`，统一两阶段初始化、窗口 resize 与帧备料。

use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{DescSet, SetLayout, SetLayouts};
use crate::render::core::device::context::Context;
use crate::render::core::record::graphics::PipelineRef;
use crate::render::stats::frame_trace::Prepared;

use super::cluster::{ClusterBuildDraw, ClusterBuildPass, LightClusterTable};
use super::composite_pipeline::CompositePipeline;

/// 光照/分簇初始化阶段 A 产物：建光源分簇常驻表并交出 set 布局。
pub struct LightingStage {
    clusters: LightClusterTable,
}

impl LightingStage {
    pub fn new(ctx: &Context, extent: vk::Extent2D) -> Result<Self> {
        Ok(Self {
            clusters: LightClusterTable::new(ctx, extent)?,
        })
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        self.clusters.set_layout()
    }

    pub fn finish(self, ctx: &Context, set_layouts: &SetLayouts) -> Result<LightingGpu> {
        let composite = CompositePipeline::new(ctx, set_layouts)?;
        let cluster_build = ClusterBuildPass::new(ctx, set_layouts)?;
        Ok(LightingGpu {
            composite,
            cluster_build,
            clusters: self.clusters,
        })
    }
}

/// 延迟光照与光源分簇自治 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆合成与分簇管线，再拆光源分簇常驻表。
#[derive(Resource)]
pub struct LightingGpu {
    composite: CompositePipeline,
    cluster_build: ClusterBuildPass,
    clusters: LightClusterTable,
}

impl LightingGpu {
    /// 窗口 resize 时幂等重建分簇网格表（光源常驻表本身不重建）。
    pub fn resize(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.clusters.rebuild(ctx, extent)
    }

    /// 备料本帧 `cluster_build` dispatch（空场自动跳过并自报追踪）。
    #[must_use]
    pub fn prepare_cluster_build(&self, instance_count: u32) -> Prepared<ClusterBuildDraw> {
        if instance_count == 0 {
            Prepared::skipped("空场")
        } else {
            Prepared::recorded(self.cluster_build.draw(self.clusters.grid()))
        }
    }

    #[must_use]
    pub fn composite_rec(&self) -> PipelineRef {
        self.composite.rec()
    }

    #[must_use]
    pub fn frame_set(&self, slot: usize) -> DescSet {
        self.clusters.frame_set(slot)
    }

    #[must_use]
    pub fn clusters(&self) -> &LightClusterTable {
        &self.clusters
    }

    pub fn clusters_mut(&mut self) -> &mut LightClusterTable {
        &mut self.clusters
    }
}
