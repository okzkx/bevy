//! 级联阴影运行时自治包：收拢 `ShadowPipeline` + `ShadowBuildPass` + `ShadowTargets`，
//! 统一两阶段初始化与拆除顺序。

use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{DescSet, SetLayout, SetLayouts};
use crate::render::core::device::context::Context;

use super::shadow_build::ShadowBuildPass;
use super::shadow_map::{ShadowPipeline, ShadowTargets};

/// 阴影初始化阶段 A 产物：建四级联深度图/UBO/命令环并交出 set 布局。
pub struct ShadowStage {
    targets: ShadowTargets,
}

impl ShadowStage {
    pub fn new(ctx: &Context) -> Result<Self> {
        Ok(Self {
            targets: ShadowTargets::new(ctx)?,
        })
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        self.targets.set_layout()
    }

    pub fn finish(self, ctx: &Context, set_layouts: &SetLayouts) -> Result<ShadowGpu> {
        let pipeline = ShadowPipeline::new(ctx, set_layouts)?;
        let build_pass = ShadowBuildPass::new(ctx, set_layouts)?;
        Ok(ShadowGpu {
            pipeline,
            build_pass,
            targets: self.targets,
        })
    }
}

/// 级联阴影自治 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆管线与命令组装 compute，再拆 `targets`。
#[derive(Resource)]
pub struct ShadowGpu {
    pipeline: ShadowPipeline,
    build_pass: ShadowBuildPass,
    targets: ShadowTargets,
}

impl ShadowGpu {
    /// 指定帧槽的阴影描述符集（供 `cull` / `gi` / `composite` 绑定）。
    #[must_use]
    pub fn frame_set(&self, slot: usize) -> DescSet {
        self.targets.frame_set(slot)
    }

    /// 帧备料期内部拆字段借用。
    pub(crate) fn prepare_parts(&self) -> (&ShadowTargets, &ShadowPipeline, &ShadowBuildPass) {
        (&self.targets, &self.pipeline, &self.build_pass)
    }

    pub(crate) fn targets_mut(&mut self) -> &mut ShadowTargets {
        &mut self.targets
    }

    pub(super) fn targets(&self) -> &ShadowTargets {
        &self.targets
    }
}
