//! Hi-Z 深度归约 compute 管线与逐级录制逻辑（复用 `ImageBarrier::with_range`）。

use ash::{vk, Device};

use ash_render_core::error::Result;
use ash_render_core::core::binding::pipeline_layout::PipelineDesc;
use ash_render_core::core::binding::set_layout::{SetLayout, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::barrier::ImageBarrier;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::compute::ComputePipeline;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::core::record::compute::Handoff;

use super::super::resources::{HizPyramid, HIZ_REDUCE_SET_DESC};

pub(crate) static HIZ_DOWNSAMPLE_PIPELINE: PipelineDesc = PipelineDesc::compute(
    "hiz_downsample",
    "hiz_downsample",
    &[&HIZ_REDUCE_SET_DESC],
    0,
);

/// Hi-Z 深度归约 compute 管线（进程级，跨 resize 复用）。
pub struct HizReducePass {
    pipeline: ComputePipeline,
}

impl HizReducePass {
    /// 按金字塔归约描述符集布局创建归约管线。
    ///
    /// # Errors
    /// 配方对账不过或管线创建失败。
    pub fn new(ctx: &Context, reduce_layout: SetLayout, shaders: &ShaderLibrary) -> Result<Self> {
        let layouts = SetLayouts::new([reduce_layout])?;
        Ok(Self {
            pipeline: ComputePipeline::new(ctx, &HIZ_DOWNSAMPLE_PIPELINE, &layouts, shaders)?,
        })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        r: &mut PipelineReloader<'_>,
        reduce_layout: SetLayout,
    ) -> Result<()> {
        if r.is_dirty(&HIZ_DOWNSAMPLE_PIPELINE) {
            let layouts = SetLayouts::new([reduce_layout])?;
            r.with_layouts(&layouts)
                .compute(&mut self.pipeline, &HIZ_DOWNSAMPLE_PIPELINE)?;
        }
        Ok(())
    }

    /// 录制一帧 Hi-Z 归约链：进场全链布局屏障 → 逐级绑 set 并 dispatch → 级间 compute 屏障。
    pub(crate) fn record(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        pyramid: &HizPyramid,
        slot: usize,
    ) {
        use vk::{AccessFlags as A, ImageLayout as L, PipelineStageFlags as S};
        let reduction = self.pipeline.handles();
        let levels = pyramid.levels();
        unsafe {
            let (old_layout, src_stage, src_access) = if pyramid.is_slot_initialized(slot) {
                (L::GENERAL, S::COMPUTE_SHADER, A::SHADER_READ)
            } else {
                (L::UNDEFINED, S::TOP_OF_PIPE, A::empty())
            };
            ImageBarrier::transition(
                pyramid.image(slot),
                vk::ImageAspectFlags::COLOR,
                (old_layout, L::GENERAL),
                (src_stage, S::COMPUTE_SHADER),
                (src_access, A::SHADER_WRITE),
            )
            .with_range(0, levels, 0, 1)
            .record(device, cb);
            // 金字塔从半分辨率 mip 0 起建：level 0 归约全分辨率深度附件，level ≥ 1 归约上一级。
            for level in 0..levels {
                reduction.bind(device, cb, &[pyramid.reduce_set(slot, level)]);
                let (w, h) = pyramid.level_dims(level);
                device.cmd_dispatch(cb, w.div_ceil(8), h.div_ceil(8), 1);
                if level + 1 < levels {
                    Handoff::ComputeRead.barrier().record(device, cb);
                }
            }
        }
    }
}
