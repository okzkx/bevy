//! 表面缓存 GI 运行时自治包：收拢 `GiPipelines` + `SurfaceCacheTable` + `ScgiTargets` +
//! `GiSetLayout`，统一两阶段初始化、帧槽统计收割、帧准备与提交后状态发布。

use ash::vk;
use bevy::log::info;
use bevy::math::Vec3;

use ash_render_core::core::binding::set_layout::{SetLayout, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::error::Result;

use super::config::volume::auto_config_for_bounds;
use super::config::{GiSettings, SurfaceCacheConfig};
use super::passes::scheduler::{prepare_gi_frame, GiPrepareContext, GiPreparedFrame};
use super::resources::{
    GiPipelines, GiSetLayout, ScgiTargets, SurfaceCacheTable, COUNTER_SKY_OPEN_HITS,
    COUNTER_SKY_OPEN_TOTAL,
};

/// GI 初始化阶段 A 产物：建好 layout、常驻表与双缓冲 SCGI 目标，交出 3 个 set 布局。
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
        shaders: &ShaderLibrary,
        ray_tracing_available: bool,
    ) -> Result<GiGpu> {
        let pipelines = GiPipelines::new(ctx, set_layouts, shaders, ray_tracing_available)?;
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
/// 字段声明顺序即 `Drop` 顺序：先拆管线，再拆表与 SCGI 目标，最后拆 `GiSetLayout`。
pub struct GiGpu {
    pipelines: GiPipelines,
    tables: SurfaceCacheTable,
    scgi: ScgiTargets,
    set_layout: GiSetLayout,
}

impl GiGpu {
    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下同步重建 SCGI 1/4 与全分辨率目标。
    ///
    /// # Errors
    /// 目标图创建、描述符重写或初始布局迁移失败。
    pub(super) fn resize_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.scgi.ensure_idle(ctx, extent)
    }

    /// 按脏着色器集合原位重建受影响的 GI 管线。
    pub(super) fn reload_pipelines_idle(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        self.pipelines.reload_if_affected(r)
    }

    /// 帧首清除上一轮未提交的 provenance 资格。
    pub(super) fn invalidate_frame_submission(&mut self) {
        self.tables.invalidate_frame_submission();
    }

    /// 本帧槽 fence 等完后调用：收割上一轮 GPU 拷回的 160B 异步统计快照。
    pub(super) fn on_slot_ready(&mut self, slot: usize) -> Result<()> {
        self.tables.harvest_slot_stats(slot)
    }

    /// 场景卸载后清空 CPU 缓存统计与待收割标志。
    pub(super) fn reset_cached_stats(&mut self) {
        self.tables.reset_cached_stats();
    }

    /// 场景自适应 Volume 规格：场景包围盒就绪后按三轴尺度调整级联与最细体素。
    pub(super) fn maybe_adapt_volume(
        &mut self,
        ctx: &Context,
        settings: &mut GiSettings,
        scene_extents: Vec3,
        instance_count: u32,
        aabb_ready: bool,
    ) -> Result<bool> {
        let scene_diag = scene_extents.length();
        if !settings.enabled
            || !settings.auto_volume
            || instance_count == 0
            || !aabb_ready
            || !scene_extents.is_finite()
            || !(scene_diag.is_finite() && scene_diag > 1.0)
        {
            return Ok(false);
        }
        let desired = auto_config_for_bounds(settings.config, scene_extents);
        let current = self.tables.config();
        if (desired.cascades, desired.voxel_min.to_bits())
            == (current.cascades, current.voxel_min.to_bits())
        {
            return Ok(false);
        }
        unsafe { ctx.device.device_wait_idle()? };
        self.rebuild_table(ctx, desired)?;
        settings.config = desired;
        info!(
            "GI 自适应 Volume：场景尺寸 ({:.1}×{:.1}×{:.1} m，对角线 {:.1} m) → {} 级联（覆盖 {:.0} m，最细体素 {:.2} m）",
            scene_extents.x,
            scene_extents.y,
            scene_extents.z,
            scene_diag,
            desired.cascades,
            desired.size(),
            desired.voxel_min,
        );
        Ok(true)
    }

    /// 统一帧准备：尺寸对齐 → 门控推进 → UBO/光源写入 → 录制束与合成采样集组装。
    pub(super) fn prepare(&mut self, req: GiPrepareContext<'_>) -> Result<GiPreparedFrame> {
        prepare_gi_frame(&mut self.tables, &self.pipelines, &mut self.scgi, req)
    }

    /// `queue_submit` 成功后发布本帧实际生产者与全分辨率辐照度槽位写完标志。
    pub(super) fn on_submitted(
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
            self.scgi.mark_written(slot);
        }
    }

    /// 按新规格重建常驻表并同步清空 SCGI 时域历史（复用同一 `GiSetLayout`，管线无需重建）。
    pub(super) fn rebuild_table(
        &mut self,
        ctx: &Context,
        config: SurfaceCacheConfig,
    ) -> Result<()> {
        let new_table = SurfaceCacheTable::new(ctx, config, self.set_layout.raw())?;
        self.tables = new_table;
        self.scgi.reset_history();
        Ok(())
    }

    /// 清空屏幕空间 SCGI 双缓冲时域历史（整场景卸载时调用）。
    pub(super) fn reset_scgi_history(&mut self) {
        self.scgi.reset_history();
    }

    /// 返回相机上半球纯几何天空开放度（0 = 全密闭室内，1 = 露天）；无有效探针样本时返回 `None`。
    #[must_use]
    pub(super) fn camera_sky_openness(&self) -> Option<f32> {
        let counters = self.tables.cached_counters();
        let total = counters[COUNTER_SKY_OPEN_TOTAL];
        if total == 0 {
            return None;
        }
        Some((counters[COUNTER_SKY_OPEN_HITS] as f32 / total as f32).clamp(0.0, 1.0))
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
