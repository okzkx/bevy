//! 屏幕空间反射（SSR）自治运行时包：两阶段初始化（[`ReflectionStage`] → [`ReflectionGpu`]）、
//! 按 `scale` 懒重建、帧备料（[`ReflectionGpu::prepare`]）与提交后历史翻转（[`ReflectionGpu::on_submitted`]）。

use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{SetLayout, SetLayouts};
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::pipeline_reloader::PipelineReloader;
use crate::render::core::pipeline::render_pack_lifecycle::{
    RenderPackLifecycle, RenderPackTier, ResizeContext,
};

use super::passes::scheduler::{
    prepare_reflection_draw, ReflectionPrepareInput, ReflectionPrepared, ReflectionSubmitted,
};
use super::resources::{ReflectionPipelines, ReflectionTargets};

/// SSR 初始化阶段 A 产物：建目标并交出三个 set 布局（march / resolve / sample）。
pub struct ReflectionStage {
    targets: ReflectionTargets,
}

impl ReflectionStage {
    /// 阶段 A：建反射目标（初始默认半分辨率 scale = 2）。
    ///
    /// # Errors
    /// 目标图、布局、描述符集或初始化提交失败。
    pub fn new(ctx: &Context, extent: vk::Extent2D) -> Result<Self> {
        let mut targets = ReflectionTargets::new(ctx)?;
        targets.ensure(ctx, extent, 2)?;
        Ok(Self { targets })
    }

    /// 供 `SetLayouts` 登记的三个布局。
    #[must_use]
    pub fn layouts(&self) -> [SetLayout; 3] {
        self.targets.layouts()
    }

    /// 阶段 B：接入全局 `SetLayouts` 建拷贝/步进/解析/合成四条管线，产出 [`ReflectionGpu`]。
    ///
    /// # Errors
    /// 任一管线创建失败。
    pub fn finish(self, ctx: &Context, set_layouts: &SetLayouts) -> Result<ReflectionGpu> {
        let pipelines = ReflectionPipelines::new(ctx, set_layouts)?;
        Ok(ReflectionGpu {
            pipelines,
            targets: self.targets,
        })
    }
}

/// 屏幕空间反射自治 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆四条管线，再拆 `targets`（含池、布局与图像）。
#[derive(Resource)]
pub struct ReflectionGpu {
    pipelines: ReflectionPipelines,
    targets: ReflectionTargets,
}

impl RenderPackLifecycle for ReflectionGpu {
    fn pack_name(&self) -> &'static str {
        "ReflectionGpu"
    }

    fn tier(&self) -> RenderPackTier {
        RenderPackTier::Skin
    }

    fn resize_idle(&mut self, rc: &ResizeContext<'_>) -> Result<()> {
        let scale = self.targets.scale();
        self.targets.ensure_idle(rc.ctx, rc.extent, scale)
    }

    fn reload_pipelines_idle(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        let (ctx, layouts, overrides, dirty) = (r.ctx(), r.layouts(), r.overrides(), r.dirty());
        self.pipelines
            .reload_if_affected(ctx, layouts, overrides, dirty, r.rebuilt_mut())
    }
}

impl ReflectionGpu {

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下按当前 scale 幂等重建反射目标。
    ///
    /// # Errors
    /// 图像重建或描述符更新失败。
    pub fn resize_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        let scale = self.targets.scale();
        self.targets.ensure_idle(ctx, extent, scale)
    }

    /// 窗口 resize 时按当前 scale 幂等重建反射目标。
    ///
    /// # Errors
    /// 图像重建或描述符更新失败。
    pub fn resize(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        let scale = self.targets.scale();
        self.targets.ensure(ctx, extent, scale)
    }

    /// 帧首确保目标尺寸与 `scale` 匹配并组装本帧录制束与待提交历史更新载荷。
    ///
    /// # Errors
    /// 目标按新尺寸/`scale` 重建失败。
    pub fn prepare(
        &mut self,
        ctx: &Context,
        input: ReflectionPrepareInput<'_>,
    ) -> Result<ReflectionPrepared> {
        self.targets
            .ensure(ctx, input.extent, input.settings.scale)?;
        Ok(prepare_reflection_draw(&self.targets, &self.pipelines, input))
    }

    /// 仅在 `queue_submit` 成功后调用：翻转时域历史奇偶、记下投影矩阵/位姿并发布新鲜槽位。
    pub fn on_submitted(&mut self, slot: usize, submitted: Option<ReflectionSubmitted>) {
        if let Some(sub) = submitted {
            self.targets
                .ledger_mut()
                .on_submitted(slot, sub.view_proj, sub.camera);
        }
    }

    pub(crate) fn targets(&self) -> &ReflectionTargets {
        &self.targets
    }
}
