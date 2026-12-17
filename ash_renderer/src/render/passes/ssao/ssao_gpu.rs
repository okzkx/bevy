//! SSAO 运行时自治包：两阶段初始化（[`SsaoStage`] → [`SsaoGpu`]）、resize、每帧备料与提交后新鲜度发布。

use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{DescSet, SetLayout, SetLayouts};
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::pipeline_reloader::PipelineReloader;
use crate::render::core::pipeline::render_pack_lifecycle::{
    RenderPackLifecycle, RenderPackTier, ResizeContext,
};
use crate::render::stats::prepared::Prepared;

use super::passes::frame_draw::SsaoFrameDraw;
use super::passes::scheduler::{prepare_ssao_draw, SsaoPrepareInput};
use super::resources::{SsaoPipelines, SsaoTargets};

/// SSAO 初始化阶段 A 产物：建目标并交出 storage / sample 两个 set 布局。
pub struct SsaoStage {
    targets: SsaoTargets,
}

impl SsaoStage {
    /// 阶段 A：建目标、布局与 1×1 白 dummy，并按初始尺寸建好 AO 图。
    ///
    /// # Errors
    /// 目标创建、布局迁移或描述符写失败。
    pub fn new(ctx: &Context, extent: vk::Extent2D) -> Result<Self> {
        let mut targets = SsaoTargets::new(ctx)?;
        targets.ensure(ctx, extent)?;
        Ok(Self { targets })
    }

    /// 供 `SetLayouts` 登记的两个布局（storage + sample）。
    #[must_use]
    pub fn layouts(&self) -> [SetLayout; 2] {
        self.targets.layouts()
    }

    /// 阶段 B：接入全局 `SetLayouts` 建两条 compute 管线，产出自治资源 [`SsaoGpu`]。
    ///
    /// # Errors
    /// 任一 compute 管线创建失败。
    pub fn finish(self, ctx: &Context, set_layouts: &SetLayouts) -> Result<SsaoGpu> {
        let pipelines = SsaoPipelines::new(ctx, set_layouts)?;
        Ok(SsaoGpu {
            pipelines,
            targets: self.targets,
            frame_index: 0,
        })
    }
}

/// SSAO 自治 GPU 运行时资源（字段声明序即 `Drop` 序：先拆管线，再拆 `targets`）。
#[derive(Resource)]
pub struct SsaoGpu {
    pipelines: SsaoPipelines,
    targets: SsaoTargets,
    /// IGN 旋转扰动的逐帧序号（不做时域累积）。
    frame_index: u32,
}

impl RenderPackLifecycle for SsaoGpu {
    fn pack_name(&self) -> &'static str {
        "SsaoGpu"
    }

    fn tier(&self) -> RenderPackTier {
        RenderPackTier::Skin
    }

    fn resize_idle(&mut self, rc: &ResizeContext<'_>) -> Result<()> {
        self.targets.ensure_idle(rc.ctx, rc.extent)
    }

    fn reload_pipelines_idle(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        let (ctx, layouts, overrides, dirty) = (r.ctx(), r.layouts(), r.overrides(), r.dirty());
        self.pipelines
            .reload_if_affected(ctx, layouts, overrides, dirty, r.rebuilt_mut())
    }
}

impl SsaoGpu {

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下幂等重建尺寸相关 AO 目标。
    ///
    /// # Errors
    /// 图像重建或描述符更新失败。
    pub fn resize_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.targets.ensure_idle(ctx, extent)
    }

    /// 幂等重建尺寸相关 AO 目标（resize 回调使用）。
    ///
    /// # Errors
    /// 图像重建或描述符更新失败。
    pub fn resize(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.targets.ensure(ctx, extent)
    }

    /// 备料本帧 SSAO：确保目标尺寸匹配，返回 `(自报追踪的录制束, 合成第 7 集采样句柄)`。
    ///
    /// # Errors
    /// 目标按新尺寸重建失败。
    pub fn prepare(
        &mut self,
        ctx: &Context,
        input: SsaoPrepareInput<'_>,
    ) -> Result<(Prepared<SsaoFrameDraw>, DescSet)> {
        self.targets.ensure(ctx, input.extent)?;
        let frame_index = self.frame_index;
        self.frame_index = self.frame_index.wrapping_add(1);
        Ok(prepare_ssao_draw(
            &self.targets,
            &self.pipelines,
            &input,
            frame_index,
        ))
    }

    /// `queue_submit` 成功后发布本槽 AO 新鲜度（供 `ssao_stats`/`ssao_dump` 判有效槽）。
    pub fn on_submitted(&mut self, slot: usize, recorded: bool) {
        if recorded {
            self.targets.mark_written(slot);
        }
    }

    pub(crate) fn targets(&self) -> &SsaoTargets {
        &self.targets
    }
}
