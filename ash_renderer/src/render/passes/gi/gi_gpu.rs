//! 表面缓存 GI 运行时自治包：收拢 `GiPipelines` + `SurfaceCacheTable` + `ScgiTargets` +
//! `GiSetLayout`，统一两阶段初始化、1/4 屏幕目标 resize、帧首 provenance 清理与提交后发布。

use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{DescSet, SetLayout, SetLayouts};
use crate::render::core::device::context::Context;

use super::screen_gather::ScgiTargets;
use super::table::{GiSetLayout, SurfaceCacheTable};
use super::volume::SurfaceCacheConfig;
use super::{GiGateSnapshot, GiPipelines};

/// GI 初始化阶段 A 产物：建好 layout、常驻表与 1/4 屏幕目标，交出 3 个 set 布局。
pub struct GiStage {
    set_layout: GiSetLayout,
    tables: SurfaceCacheTable,
    scgi: ScgiTargets,
}

impl GiStage {
    /// 阶段 A：建 GI set layout、默认规格的表面缓存常驻表以及初始尺寸的 SCGI 目标。
    pub fn new(ctx: &Context, extent: vk::Extent2D) -> Result<Self> {
        let set_layout = GiSetLayout::new(ctx)?;
        let tables = SurfaceCacheTable::new(ctx, SurfaceCacheConfig::default(), set_layout.raw())?;
        let mut scgi = ScgiTargets::new(ctx)?;
        scgi.ensure(ctx, extent)?;
        Ok(Self {
            set_layout,
            tables,
            scgi,
        })
    }

    /// 供 `SetLayouts` 登记的三个布局（GI 表 + SCGI target + SCGI sample）。
    #[must_use]
    pub fn layouts(&self) -> [SetLayout; 3] {
        [
            self.set_layout.set_layout(),
            self.scgi.set_layout(),
            self.scgi.sample_layout(),
        ]
    }

    /// 阶段 B：接入全局 `SetLayouts` 建全部 GI compute/图形管线，产出自治资源 [`GiGpu`]。
    pub fn finish(
        self,
        ctx: &Context,
        set_layouts: &SetLayouts,
        ray_tracing_available: bool,
    ) -> Result<GiGpu> {
        let pipelines = GiPipelines::new(ctx, set_layouts, ray_tracing_available)?;
        Ok(GiGpu {
            pipelines,
            tables: self.tables,
            scgi: self.scgi,
            set_layout: self.set_layout,
        })
    }
}

/// 表面缓存 GI 自治 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆管线，再拆表与 1/4 屏幕目标，最后拆 `GiSetLayout`。
#[derive(Resource)]
pub struct GiGpu {
    pipelines: GiPipelines,
    tables: SurfaceCacheTable,
    scgi: ScgiTargets,
    set_layout: GiSetLayout,
}

impl GiGpu {
    /// 帧首清除上一轮未提交的 provenance 资格（在 `fatal_pending` 早退之前调用）。
    pub fn invalidate_frame_submission(&mut self) {
        self.tables.invalidate_frame_submission();
    }

    /// 确保 1/4 屏幕目标与当前 swapchain 尺寸对齐（幂等）。
    pub fn ensure_scgi(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.scgi.ensure(ctx, extent)
    }

    /// 合成 pass 第 6 集（全分辨率 SCGI 辐照度采样集，恒绑）。
    #[must_use]
    pub fn scgi_sample_set(&self) -> DescSet {
        self.scgi.sample_set()
    }

    /// SCGI 全分辨率辐照度图是否已被至少一次全量帧写过（冻结帧历史有效判据）。
    #[must_use]
    pub fn scgi_initialized(&self) -> bool {
        self.scgi.initialized()
    }

    /// 发布本帧门控快照（供 `gi_stats` 只读展示）。
    pub fn publish_gate(&mut self, gate: GiGateSnapshot) {
        self.tables.publish_gate(gate);
    }

    /// `queue_submit` 成功后发布本帧实际生产者与全分辨率辐照度写完标志。
    pub fn on_submitted(
        &mut self,
        slot: usize,
        has_gi: bool,
        normal_source: u32,
        has_estimation: bool,
        has_scgi: bool,
        extent: vk::Extent2D,
    ) {
        self.tables.mark_frame_submitted(
            slot,
            has_gi,
            normal_source,
            has_estimation,
            has_scgi,
            extent,
        );
        if has_scgi {
            self.scgi.mark_written();
        }
    }

    /// 帧备料期内部拆字段借用（只对 crate 内帧编排可见）。
    pub(crate) fn prepare_parts_mut(
        &mut self,
    ) -> (&mut SurfaceCacheTable, &GiPipelines, &mut ScgiTargets) {
        (&mut self.tables, &self.pipelines, &mut self.scgi)
    }

    /// 控制面关态按新规格重建常驻表（复用同一 `GiSetLayout`，管线无需重建）。
    pub(super) fn rebuild_table(
        &mut self,
        ctx: &Context,
        config: SurfaceCacheConfig,
    ) -> Result<()> {
        let new_table = SurfaceCacheTable::new(ctx, config, self.set_layout.raw())?;
        self.tables = new_table;
        Ok(())
    }

    pub(super) fn tables(&self) -> &SurfaceCacheTable {
        &self.tables
    }

    pub(super) fn tables_mut(&mut self) -> &mut SurfaceCacheTable {
        &mut self.tables
    }

    pub(super) fn scgi(&self) -> &ScgiTargets {
        &self.scgi
    }
}
