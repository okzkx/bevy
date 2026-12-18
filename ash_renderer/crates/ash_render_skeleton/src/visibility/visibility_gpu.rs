//! 可见性链运行时自治包：收拢 `CullPass` / `OcclusionPass` / `LodPass` / `IndirectPass` /
//! `HizReducePass` / `HizPyramid`，统一两阶段初始化、窗口 resize 与提交后状态发布。

use ash::vk;
use bevy::prelude::Resource;

use ash_render_core::error::Result;
use ash_render_core::core::binding::set_layout::{SetLayout, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::core::pipeline::render_pack_lifecycle::{
    RenderPackLifecycle, RenderPackTier, ResizeContext,
};
use ash_render_core::resident::tables::instance_table::InstanceTable;

use super::config::OcclusionGate;
use super::passes::{
    prepare_visibility_passes, CullPass, HizReducePass, IndirectPass, LodPass, OcclusionPass,
    SlotVisibilityDiag, VisibilityDiagnosticsMut, VisibilityOnceLogs, VisibilityPassesCtx,
    VisibilityPrepareInput, VisibilityPrepared, VisibilitySlotCache,
};
use super::resources::HizPyramid;

/// 可见性链初始化阶段 A 产物：建 Hi-Z 金字塔并交出遮挡采样集布局。
pub struct VisibilityStage {
    hiz: HizPyramid,
}

impl VisibilityStage {
    /// 创建 Hi-Z 金字塔及归约/遮挡描述符集布局。
    ///
    /// # Errors
    /// 格式能力不足或金字塔创建失败。
    pub fn new(ctx: &Context, extent: vk::Extent2D, depth_images: &[vk::Image]) -> Result<Self> {
        Ok(Self {
            hiz: HizPyramid::new(ctx, extent, depth_images)?,
        })
    }

    #[must_use]
    pub fn occlusion_layout(&self) -> SetLayout {
        self.hiz.occlusion_layout()
    }

    /// 阶段 B：接入全局 `SetLayouts` 建五条 compute 管线，产出单资源 [`VisibilityGpu`]。
    ///
    /// # Errors
    /// 任一管线创建失败。
    pub fn finish(
        self,
        ctx: &Context,
        layouts: &SetLayouts,
        shaders: &ShaderLibrary,
    ) -> Result<VisibilityGpu> {
        let cull = CullPass::new(ctx, layouts, shaders)?;
        let occlusion = OcclusionPass::new(ctx, layouts, shaders)?;
        let lod = LodPass::new(ctx, layouts, shaders)?;
        let indirect = IndirectPass::new(ctx, layouts, shaders)?;
        let hiz_reduce = HizReducePass::new(ctx, self.hiz.reduce_layout(), shaders)?;
        Ok(VisibilityGpu {
            cull,
            occlusion,
            lod,
            indirect,
            hiz_reduce,
            hiz: self.hiz,
            occlusion_gate: OcclusionGate::default(),
            logs: VisibilityOnceLogs::default(),
            slot_cache: VisibilitySlotCache::default(),
        })
    }
}

/// 可见性链运行时单资源（Drop 顺序：五条 compute 管线先于 Hi-Z 金字塔与描述符集布局）。
#[derive(Resource)]
pub struct VisibilityGpu {
    cull: CullPass,
    occlusion: OcclusionPass,
    lod: LodPass,
    indirect: IndirectPass,
    hiz_reduce: HizReducePass,
    hiz: HizPyramid,
    occlusion_gate: OcclusionGate,
    logs: VisibilityOnceLogs,
    slot_cache: VisibilitySlotCache,
}

impl RenderPackLifecycle for VisibilityGpu {
    fn pack_name(&self) -> &'static str {
        "VisibilityGpu"
    }

    fn tier(&self) -> RenderPackTier {
        RenderPackTier::Skeleton
    }

    fn resize_idle(&mut self, rc: &ResizeContext<'_>) -> Result<()> {
        self.hiz.rebuild_idle(rc.ctx, rc.extent, rc.depth_images)
    }

    fn reload_pipelines_idle(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        let (ctx, layouts, shaders, dirty) = (r.ctx(), r.layouts(), r.shaders(), r.dirty());
        self.cull
            .reload_if_affected(ctx, layouts, shaders, dirty, r.rebuilt_mut())?;
        self.occlusion
            .reload_if_affected(ctx, layouts, shaders, dirty, r.rebuilt_mut())?;
        self.lod
            .reload_if_affected(ctx, layouts, shaders, dirty, r.rebuilt_mut())?;
        self.indirect
            .reload_if_affected(ctx, layouts, shaders, dirty, r.rebuilt_mut())?;
        self.hiz_reduce
            .reload_if_affected(r, self.hiz.reduce_layout())
    }
}

impl VisibilityGpu {

    /// 单帧自治备料：统一裁决视锥/遮挡/LOD/indirect 录制束与追踪结果，并按需刷新诊断账面。
    ///
    /// # Errors
    /// Indirect 参数组装或按需异步诊断读回失败。
    pub fn prepare(
        &mut self,
        input: &VisibilityPrepareInput<'_>,
        instances: &mut InstanceTable,
        diags: &mut VisibilityDiagnosticsMut<'_>,
    ) -> Result<VisibilityPrepared> {
        prepare_visibility_passes(
            VisibilityPassesCtx {
                cull_pass: &self.cull,
                occlusion_pass: &self.occlusion,
                lod_pass: &self.lod,
                indirect_pass: &self.indirect,
                hiz: &self.hiz,
                occlusion_gate: &mut self.occlusion_gate,
                logs: &mut self.logs,
                slot_cache: &mut self.slot_cache,
            },
            input,
            instances,
            diags,
        )
    }

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下随深度附件同步重建 Hi-Z 金字塔。
    ///
    /// # Errors
    /// 金字塔重建失败。
    pub fn resize_idle(
        &mut self,
        ctx: &Context,
        extent: vk::Extent2D,
        depth_images: &[vk::Image],
    ) -> Result<()> {
        self.hiz.rebuild_idle(ctx, extent, depth_images)
    }

    /// 窗口 resize 时随深度附件同步重建 Hi-Z 金字塔（`initialized` 与 `warmup` 重置）。
    ///
    /// # Errors
    /// 排空或金字塔重建失败。
    pub fn resize(
        &mut self,
        ctx: &Context,
        extent: vk::Extent2D,
        depth_images: &[vk::Image],
    ) -> Result<()> {
        self.hiz.rebuild(ctx, extent, depth_images)
    }

    /// `queue_submit` 成功后发布本槽 Hi-Z 金字塔已初始化状态并推进 warmup。
    pub fn on_submitted(&mut self, slot: usize) {
        self.hiz.note_submitted(slot);
    }

    #[must_use]
    pub fn hiz_reduce(&self) -> &HizReducePass {
        &self.hiz_reduce
    }

    #[must_use]
    pub fn hiz(&self) -> &HizPyramid {
        &self.hiz
    }

    /// 读取指定对象槽的两帧前异步可见性诊断快照（仅在诊断/实体树页打开时有值）。
    #[must_use]
    pub fn slot_visibility_diag(&self, slot: u32) -> SlotVisibilityDiag {
        self.slot_cache.get(slot)
    }
}
