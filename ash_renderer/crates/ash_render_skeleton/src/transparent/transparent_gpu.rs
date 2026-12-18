//! 透明前向层运行时自治包：收拢 `TransparentPipeline` + `TransparentPasses` +
//! `TransparentTargets`，统一两阶段初始化、零拷贝帧备料与提交后槽位状态发布。

use bevy::prelude::Resource;

use ash_render_core::error::Result;
use ash_render_core::core::binding::set_layout::{SetLayout, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::core::pipeline::render_pack_lifecycle::{RenderPackLifecycle, RenderPackTier};
use ash_render_core::stats::prepared::Prepared;

use super::config::transparent_skip_reason;
use super::passes::{
    TransparentFrame, TransparentPasses, TransparentPipeline, TRANSPARENT_FORWARD_PIPELINE,
};
use super::resources::TransparentTargets;

/// 透明层初始化阶段 A 产物：建透明命令/键/计数环并交出 set 布局。
pub struct TransparentStage {
    targets: TransparentTargets,
}

impl TransparentStage {
    pub fn new(ctx: &Context) -> Result<Self> {
        Ok(Self {
            targets: TransparentTargets::new(ctx)?,
        })
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        self.targets.set_layout()
    }

    pub fn finish(
        self,
        ctx: &Context,
        set_layouts: &SetLayouts,
        shaders: &ShaderLibrary,
    ) -> Result<TransparentGpu> {
        let pipeline = TransparentPipeline::new(ctx, set_layouts, shaders)?;
        let passes = TransparentPasses::new(ctx, set_layouts, shaders)?;
        Ok(TransparentGpu {
            pipeline,
            passes,
            targets: self.targets,
            last_submitted: None,
        })
    }
}

/// 透明层自治 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆前向与三条 compute 管线，再拆透明命令目标。
#[derive(Resource)]
pub struct TransparentGpu {
    pipeline: TransparentPipeline,
    passes: TransparentPasses,
    targets: TransparentTargets,
    /// 最近一次 `queue_submit` 成功的 `(帧槽, 本帧是否录制了透明链)`，供控制面安全回读。
    last_submitted: Option<(usize, bool)>,
}

impl RenderPackLifecycle for TransparentGpu {
    fn pack_name(&self) -> &'static str {
        "TransparentGpu"
    }

    fn tier(&self) -> RenderPackTier {
        RenderPackTier::Skeleton
    }

    fn reload_pipelines_idle(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        r.custom(
            &mut self.pipeline,
            &TRANSPARENT_FORWARD_PIPELINE,
            TransparentPipeline::new,
        )?;
        let (ctx, layouts, shaders, dirty) = (r.ctx(), r.layouts(), r.shaders(), r.dirty());
        self.passes
            .reload_if_affected(ctx, layouts, shaders, dirty, r.rebuilt_mut())
    }
}

impl TransparentGpu {

    /// 备料本帧透明层录制束；空场或本帧活跃材质无透明项时自报 `AutoSkipped`，跳过全部 105 趟排序与空前向 pass。
    ///
    /// # Errors
    /// 在场行数超过透明行容量上限。
    pub fn prepare(
        &self,
        slot: usize,
        count: u32,
        has_transparent_material: bool,
    ) -> Result<Prepared<TransparentFrame<'_>>> {
        if let Some(reason) = transparent_skip_reason(count, has_transparent_material) {
            return Ok(Prepared::skipped(reason));
        }
        Ok(Prepared::recorded(TransparentFrame {
            transparent_set: self.targets.frame_set(slot),
            collect: self.passes.collect(count)?,
            sort: self.passes.sort_plan(),
            gather: self.passes.gather(count),
            pipeline: self.pipeline.rec(),
            t_commands: self.targets.command_buffer(slot),
            t_keys: self.targets.key_buffer(slot),
            t_count: self.targets.count_buffer(slot),
            command_count: count,
        }))
    }

    /// `queue_submit` 成功后发布本帧透明段执行结果。
    pub fn on_submitted(&mut self, slot: usize, executed: bool) {
        self.last_submitted = Some((slot, executed));
    }

    #[must_use]
    pub fn last_submitted(&self) -> Option<(usize, bool)> {
        self.last_submitted
    }

    pub(crate) fn targets(&self) -> &TransparentTargets {
        &self.targets
    }
}
