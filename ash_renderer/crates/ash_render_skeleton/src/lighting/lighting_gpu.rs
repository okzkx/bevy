//! 延迟光照与光源分簇运行时自治包：收拢 `CompositePipeline` + `ClusterBuildPass` +
//! `LightClusterTable`，统一两阶段初始化、窗口 resize、帧槽写入与提交后槽位发布。

use ash::vk;
use bevy::math::Mat4;
use bevy::prelude::Resource;

use ash_render_core::error::Result;
use ash_render_core::core::binding::set_layout::{DescSet, SetLayout, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::core::pipeline::render_pack_lifecycle::{
    RenderPackLifecycle, RenderPackTier, ResizeContext,
};
use ash_render_core::core::record::graphics::PipelineRef;
use ash_render_core::stats::prepared::Prepared;

use super::config::pack_cluster_uniforms;
use super::passes::{ClusterBuildDraw, ClusterBuildPass, CompositePipeline};
use super::resources::LightClusterTable;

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

    pub fn finish(
        self,
        ctx: &Context,
        set_layouts: &SetLayouts,
        shaders: &ShaderLibrary,
    ) -> Result<LightingGpu> {
        let composite = CompositePipeline::new(ctx, set_layouts, shaders)?;
        let cluster_build = ClusterBuildPass::new(ctx, set_layouts, shaders)?;
        Ok(LightingGpu {
            composite,
            cluster_build,
            clusters: self.clusters,
            last_submitted_slot: None,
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
    /// 最近一次已提交成功并运行过 `cluster_build` 的帧槽（供低频 BRP 诊断读取）。
    last_submitted_slot: Option<usize>,
}

impl RenderPackLifecycle for LightingGpu {
    fn pack_name(&self) -> &'static str {
        "LightingGpu"
    }

    fn tier(&self) -> RenderPackTier {
        RenderPackTier::Skeleton
    }

    fn resize_idle(&mut self, rc: &ResizeContext<'_>) -> Result<()> {
        self.resize_idle(rc.ctx, rc.extent)
    }

    fn reload_pipelines_idle(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        let (ctx, layouts, shaders, dirty) = (r.ctx(), r.layouts(), r.shaders(), r.dirty());
        self.composite
            .reload_if_affected(ctx, layouts, shaders, dirty, r.rebuilt_mut())?;
        self.cluster_build
            .reload_if_affected(ctx, layouts, shaders, dirty, r.rebuilt_mut())
    }
}

impl LightingGpu {

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下幂等重建分簇网格表。
    pub fn resize_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        if self.clusters.extent() != extent {
            self.last_submitted_slot = None;
        }
        self.clusters.rebuild_idle(ctx, extent)
    }

    /// 窗口 resize 时幂等重建分簇网格表（光源常驻表本身不重建；清空已提交槽避免跨尺寸误读）。
    pub fn resize(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        if self.clusters.extent() != extent {
            self.last_submitted_slot = None;
        }
        self.clusters.rebuild(ctx, extent)
    }

    /// 写本帧槽的 160B `ClusterParams` 与光源常驻表脏行（须在 `wait_for_slot` 之后调用）。
    ///
    /// # Errors
    /// uniform 或光源常驻表写入失败。
    pub fn write_slot(
        &mut self,
        slot: usize,
        view_proj: &Mat4,
        inv_view_proj: &Mat4,
        extent: vk::Extent2D,
    ) -> Result<()> {
        let uniform = pack_cluster_uniforms(
            view_proj,
            inv_view_proj,
            extent,
            self.clusters.grid(),
            self.clusters.light_count(),
        );
        self.clusters.uniform(slot).write(0, &uniform)?;
        self.clusters.write_light_dirty(slot)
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

    /// `queue_submit` 成功后发布本帧是否已运行 `cluster_build`（未跑时保留上一有效槽）。
    pub fn on_submitted(&mut self, slot: usize, built: bool) {
        if built {
            self.last_submitted_slot = Some(slot);
        }
    }

    #[must_use]
    pub fn last_submitted_slot(&self) -> Option<usize> {
        self.last_submitted_slot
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
