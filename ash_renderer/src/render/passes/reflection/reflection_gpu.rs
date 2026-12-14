//! 屏幕空间反射（SSR）运行时自治包：收拢 `ReflectionCopyPipeline` + `SsrPipelines` +
//! `ReflectionCompositePipeline` + `ReflectionTargets`，统一两阶段初始化、resize、按 scale
//! 懒重建与提交后新鲜度发布。

use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{SetLayout, SetLayouts};
use crate::render::core::device::context::Context;

use super::reflection_composite_pipeline::ReflectionCompositePipeline;
use super::reflection_copy_pipeline::ReflectionCopyPipeline;
use super::reflection_ssr_pass::SsrPipelines;
use super::reflection_targets::ReflectionTargets;

/// SSR 初始化阶段 A 产物：建目标并交出三个 set 布局（march / resolve / sample）。
pub struct ReflectionStage {
    targets: ReflectionTargets,
}

impl ReflectionStage {
    /// 阶段 A：建反射目标（初始默认半分辨率 scale = 2）。
    pub fn new(ctx: &Context, extent: vk::Extent2D) -> Result<Self> {
        let mut targets = ReflectionTargets::new(ctx)?;
        targets.ensure(ctx, extent, 2)?;
        Ok(Self { targets })
    }

    /// 供 `SetLayouts` 登记的三个布局。
    #[must_use]
    pub fn layouts(&self) -> [SetLayout; 3] {
        [
            self.targets.march_layout(),
            self.targets.resolve_layout(),
            self.targets.sample_layout(),
        ]
    }

    /// 阶段 B：接入全局 `SetLayouts` 建拷贝/步进/合成三条管线，产出 [`ReflectionGpu`]。
    pub fn finish(self, ctx: &Context, set_layouts: &SetLayouts) -> Result<ReflectionGpu> {
        let copy = ReflectionCopyPipeline::new(ctx, set_layouts)?;
        let ssr = SsrPipelines::new(ctx, set_layouts)?;
        let composite = ReflectionCompositePipeline::new(ctx, set_layouts)?;
        Ok(ReflectionGpu {
            copy,
            ssr,
            composite,
            targets: self.targets,
        })
    }
}

/// 屏幕空间反射自治 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆三条管线，再拆 `targets`（含布局与池）。
#[derive(Resource)]
pub struct ReflectionGpu {
    copy: ReflectionCopyPipeline,
    ssr: SsrPipelines,
    composite: ReflectionCompositePipeline,
    targets: ReflectionTargets,
}

impl ReflectionGpu {
    /// 窗口 resize 时按当前 scale 幂等重建反射目标。
    pub fn resize(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        let scale = self.targets.scale();
        self.targets.ensure(ctx, extent, scale)
    }

    /// 帧首按设置 scale 确保反射目标尺寸匹配（幂等）。
    pub fn ensure(&mut self, ctx: &Context, extent: vk::Extent2D, scale: u32) -> Result<()> {
        self.targets.ensure(ctx, extent, scale)
    }

    /// `queue_submit` 成功后发布本槽反射图已写完标志（供 `ssr_stats` 判读回新鲜度）。
    pub fn on_submitted(&mut self, slot: usize, recorded: bool) {
        if recorded {
            self.targets.mark_written(slot);
        }
    }

    /// 帧备料期内部拆字段借用。
    pub(crate) fn prepare_parts_mut(
        &mut self,
    ) -> (
        &mut ReflectionTargets,
        &ReflectionCopyPipeline,
        &SsrPipelines,
        &ReflectionCompositePipeline,
    ) {
        (&mut self.targets, &self.copy, &self.ssr, &self.composite)
    }

    pub(super) fn targets(&self) -> &ReflectionTargets {
        &self.targets
    }
}
