//! 后处理链运行时自治包：收拢 Bloom / Exposure / ColorScope / ColorGrading / SMAA /
//! PresentTonemap 共 10 个后链 GPU 资源，统一两阶段初始化、resize 与拆除顺序。

use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{SetLayout, SetLayouts};
use crate::render::core::device::context::Context;
use crate::render::core::device::transfer::Uploader;
use crate::render::core::port_error::{port_internal, port_res, port_res_mut, PortError};
use crate::render::core::record::graphics::PipelineRef;
use crate::render::frame::frame_pool::FramePool;

use super::bloom::{BloomPipelines, BloomTargets};
use super::color_grading::ColorGradingTargets;
use super::color_scope::{ColorScopePipelines, ColorScopeTargets};
use super::exposure::{ExposurePipelines, ExposureTargets};
use super::present_tonemap_pipeline::PresentTonemapPipeline;
use super::smaa::{SmaaPipelines, SmaaTargets};

/// 后处理链初始化阶段 A 产物：建全部后链目标并交出 8 个 set 布局。
pub struct PostStage {
    bloom: BloomTargets,
    exposure: ExposureTargets,
    color_scope: ColorScopeTargets,
    grading: ColorGradingTargets,
    smaa: SmaaTargets,
}

impl PostStage {
    pub fn new(ctx: &Context, uploader: &mut Uploader, extent: vk::Extent2D) -> Result<Self> {
        let bloom = BloomTargets::new(ctx, extent)?;
        let exposure = ExposureTargets::new(ctx)?;
        let color_scope = ColorScopeTargets::new(ctx)?;
        let grading = ColorGradingTargets::new(ctx)?;
        let smaa = SmaaTargets::new(ctx, uploader, extent)?;
        Ok(Self {
            bloom,
            exposure,
            color_scope,
            grading,
            smaa,
        })
    }

    /// 供 `SetLayouts` 登记的 8 个后链 set 布局。
    #[must_use]
    pub fn layouts(&self) -> [SetLayout; 8] {
        [
            self.bloom.tex_layout(),
            self.bloom.up_layout(),
            self.exposure.layouts()[0],
            self.exposure.layouts()[1],
            self.color_scope.layout(),
            self.grading.layout(),
            self.smaa.layout_a(),
            self.smaa.layout_b(),
        ]
    }

    /// 阶段 B：接入 `SetLayouts` 建全部后链管线，产出单资源 [`PostGpu`]。
    pub fn finish(self, ctx: &Context, set_layouts: &SetLayouts) -> Result<PostGpu> {
        let tonemap = PresentTonemapPipeline::new(ctx, set_layouts)?;
        let bloom_pipelines = BloomPipelines::new(ctx, set_layouts)?;
        let exposure_pipelines = ExposurePipelines::new(ctx, set_layouts)?;
        let color_scope_pipelines = ColorScopePipelines::new(ctx, set_layouts)?;
        let smaa_pipelines = SmaaPipelines::new(ctx, set_layouts)?;
        Ok(PostGpu {
            tonemap,
            bloom_pipelines,
            exposure_pipelines,
            color_scope_pipelines,
            smaa_pipelines,
            bloom: self.bloom,
            exposure: self.exposure,
            color_scope: self.color_scope,
            grading: self.grading,
            smaa: self.smaa,
        })
    }
}

/// 后处理链自治 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆五组管线，再拆五组目标与布局。
#[derive(Resource)]
pub struct PostGpu {
    tonemap: PresentTonemapPipeline,
    bloom_pipelines: BloomPipelines,
    exposure_pipelines: ExposurePipelines,
    color_scope_pipelines: ColorScopePipelines,
    smaa_pipelines: SmaaPipelines,
    bloom: BloomTargets,
    exposure: ExposureTargets,
    color_scope: ColorScopeTargets,
    grading: ColorGradingTargets,
    smaa: SmaaTargets,
}

/// 帧备料期对后链内部目标与管线的拆分借用视图。
pub(crate) struct PostGpuParts<'a> {
    pub(crate) bloom: &'a mut BloomTargets,
    pub(crate) bloom_pipelines: &'a BloomPipelines,
    pub(crate) smaa: &'a mut SmaaTargets,
    pub(crate) smaa_pipelines: &'a SmaaPipelines,
    pub(crate) exposure: &'a mut ExposureTargets,
    pub(crate) exposure_pipelines: &'a ExposurePipelines,
    pub(crate) color_scope: &'a mut ColorScopeTargets,
    pub(crate) color_scope_pipelines: &'a ColorScopePipelines,
    pub(crate) grading: &'a mut ColorGradingTargets,
}

impl PostGpu {
    /// 窗口 resize 时幂等重建 Bloom 与 SMAA 尺寸相关目标。
    pub fn resize(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.bloom.rebuild(ctx, extent)?;
        self.smaa.rebuild(ctx, extent)
    }

    #[must_use]
    pub fn tonemap_rec(&self) -> PipelineRef {
        self.tonemap.rec()
    }

    #[must_use]
    pub fn bloom(&self) -> &BloomTargets {
        &self.bloom
    }

    #[must_use]
    pub fn smaa(&self) -> &SmaaTargets {
        &self.smaa
    }

    #[must_use]
    pub fn exposure(&self) -> &ExposureTargets {
        &self.exposure
    }

    pub fn exposure_mut(&mut self) -> &mut ExposureTargets {
        &mut self.exposure
    }

    #[must_use]
    pub fn color_scope(&self) -> &ColorScopeTargets {
        &self.color_scope
    }

    #[must_use]
    pub fn grading(&self) -> &ColorGradingTargets {
        &self.grading
    }

    /// 仅在 `queue_submit` 成功后发布本槽曝光提交账本。
    pub fn on_submitted(&mut self, slot: usize, ran_exposure: bool) {
        if ran_exposure {
            self.exposure.mark_submitted(slot);
        }
    }

    pub(crate) fn parts_mut(&mut self) -> PostGpuParts<'_> {
        PostGpuParts {
            bloom: &mut self.bloom,
            bloom_pipelines: &self.bloom_pipelines,
            smaa: &mut self.smaa,
            smaa_pipelines: &self.smaa_pipelines,
            exposure: &mut self.exposure,
            exposure_pipelines: &self.exposure_pipelines,
            color_scope: &mut self.color_scope,
            color_scope_pipelines: &self.color_scope_pipelines,
            grading: &mut self.grading,
        }
    }
}

/// 读回最近已完成曝光提交帧槽的自动曝光适应状态（`[adapted_log2, scale, avg_log2, initialized]`）。
///
/// 先按 `FramePool::wait_slot_fence(slot)` 等该槽 GPU 写完再读，消除主机与在飞提交的竞争。
pub fn read_exposure_state(world: &mut bevy::prelude::World) -> Result<[f32; 4], PortError> {
    let slot = {
        let submitted = port_res::<PostGpu>(world)?
            .exposure()
            .last_submitted_slot();
        let frames = port_res::<FramePool>(world)?;
        let slot = submitted.unwrap_or_else(|| frames.current_index());
        frames
            .wait_slot_fence(slot)
            .map_err(port_internal("等待曝光帧槽 fence 失败"))?;
        slot
    };
    port_res_mut::<PostGpu>(world)?
        .exposure_mut()
        .read_state(slot)
        .map_err(port_internal("曝光状态读失败"))
}
