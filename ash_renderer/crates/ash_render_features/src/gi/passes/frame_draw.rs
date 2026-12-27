//! 屏幕前光照（`PreLighting`）GI 帧录制束（[`GiFrameDraw`]）：跨帧 WAR 屏障与 GPU 计数/Indirect 清零 →
//! 世界准备/分配/估计/滤波（GPU-driven Indirect Dispatch）→ 屏幕消费链 →
//! 160B 异步统计回读拷贝 + 末段屏障。

use ash::{vk, Device};

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::device::barrier::MemoryBarrierDesc;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff, IndirectSlice};
use crate::gi::resources::{
    GI_COUNTERS_SIZE, GI_EMISSIVE_CDF_TOTAL_OFFSET, GI_EMISSIVE_META_OFFSET,
    GI_EMISSIVE_META_SIZE, RING_CONFIG_SIZE,
};
use ash_render_core::stats::gpu_timer::{FrameMark, TimestampPoint};

use super::debug_view::GiViewDraw;
use super::emissive::{
    GiEmissiveBuildDraw, GiEmissiveCdfDraw, GiEmissivePlanDraw, GiLightSampleDraw,
};
use super::estimation::{GiBounceAllocDraw, GiEstimationDraw};
use super::screen_chain::{
    GiDenoiseDraw, GiScreenGatherDraw, GiScreenGuideDraw, GiScreenTemporalDraw, GiUpsampleDraw,
};
use super::world_filter::{GiSpatialFilterDraw, GiTemporalFilterDraw};
use super::world_prep::{GiAllocDraw, GiFlatNormalDraw};

/// 屏幕前光照 GI 帧录制束（GI 关或冻结时为 None）。
pub struct GiFrameDraw {
    pub scrolling: Option<ComputeHandles>,
    pub scrolling_groups: u32,
    pub eviction: ComputeHandles,
    pub defrag: ComputeHandles,
    pub defrag_waves: u32,
    pub flat_normal: Option<GiFlatNormalDraw>,
    pub alloc: Option<GiAllocDraw>,
    pub emissive_plan: Option<GiEmissivePlanDraw>,
    pub emissive_build: Option<GiEmissiveBuildDraw>,
    pub emissive_cdf: Option<GiEmissiveCdfDraw>,
    pub light_sampling: Option<GiLightSampleDraw>,
    pub estimation: Option<GiEstimationDraw>,
    pub bounce_alloc: Option<GiBounceAllocDraw>,
    pub spatial_filter: Option<GiSpatialFilterDraw>,
    pub temporal_filter: Option<GiTemporalFilterDraw>,
    pub screen_guide: Option<GiScreenGuideDraw>,
    pub screen_gather: Option<GiScreenGatherDraw>,
    pub screen_temporal: Option<GiScreenTemporalDraw>,
    pub denoise: Vec<GiDenoiseDraw>,
    pub upsample: Option<GiUpsampleDraw>,
    pub gi_set: DescSet,
    pub view: Option<GiViewDraw>,
    pub(crate) ring_buf: vk::Buffer,
    pub(crate) counters_buf: vk::Buffer,
    pub(crate) dispatch_args_buf: vk::Buffer,
    pub(crate) emissive_cdf_buf: vk::Buffer,
    pub(crate) stats_readback_buf: vk::Buffer,
    pub(crate) reset_emissive_meta: bool,
}

impl GiFrameDraw {
    /// 录制完整 GI 帧链路：GPU 清计数 → 世界准备/分配/估计/滤波 → 屏幕链 → 160B 异步回读拷贝 + 屏障。
    pub(crate) fn record(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        mark: Option<&FrameMark<'_>>,
    ) {
        self.record_clear_counters(device, cb);
        self.record_meta_passes(device, cb);
        if let Some(flat_normal) = &self.flat_normal {
            flat_normal.record(device, cb);
        }
        if let Some(alloc) = &self.alloc {
            alloc.record(device, cb, self.gi_set);
        }
        self.record_estimation_chain(device, cb, mark);
        self.record_stats_readback(device, cb);
        unsafe { Handoff::ComputeFragmentRead.barrier().record(device, cb) };
    }

    /// 跨帧 WAR 屏障 + GPU 侧 `vkCmdFillBuffer` 清零本帧计数器与活跃/自发光 indirect 头。
    fn record_clear_counters(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            // 跨帧共享单份 GI 表与 dispatch_args，清零前先闭合上一帧 compute/indirect 以及透明前向/调试视图的读写。
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::COMPUTE_SHADER
                    | vk::PipelineStageFlags::DRAW_INDIRECT
                    | vk::PipelineStageFlags::VERTEX_SHADER
                    | vk::PipelineStageFlags::FRAGMENT_SHADER,
                src_access: vk::AccessFlags::SHADER_READ
                    | vk::AccessFlags::SHADER_WRITE
                    | vk::AccessFlags::INDIRECT_COMMAND_READ,
                dst_stage: vk::PipelineStageFlags::TRANSFER,
                dst_access: vk::AccessFlags::TRANSFER_WRITE,
            }
            .record(device, cb);

            device.cmd_fill_buffer(cb, self.counters_buf, 0, GI_COUNTERS_SIZE, 0);

            // 每帧重置活跃表 indirect x 与 active_count（保留 y=1, z=1 与持久化 eviction x）。
            device.cmd_fill_buffer(cb, self.dispatch_args_buf, 0, 4, 0);
            device.cmd_fill_buffer(cb, self.dispatch_args_buf, 12, 4, 0);

            // 仅在自发光表重建/清空帧重置 emissive indirect x、[chunk_overflow, total, overflow, culled]
            // 以及 CDF 末尾总功率槽（实例清空帧不跑 CDF compute 时保证总功率归零）。
            if self.reset_emissive_meta {
                device.cmd_fill_buffer(cb, self.dispatch_args_buf, 32, 4, 0);
                device.cmd_fill_buffer(cb, self.dispatch_args_buf, 44, 20, 0);
                device.cmd_fill_buffer(
                    cb,
                    self.emissive_cdf_buf,
                    GI_EMISSIVE_CDF_TOTAL_OFFSET,
                    4,
                    0,
                );
            }

            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::TRANSFER_WRITE,
                dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER
                    | vk::PipelineStageFlags::DRAW_INDIRECT,
                dst_access: vk::AccessFlags::SHADER_READ
                    | vk::AccessFlags::SHADER_WRITE
                    | vk::AccessFlags::INDIRECT_COMMAND_READ,
            }
            .record(device, cb);
        }
    }

    /// 滚动 → 整理（先压紧再构活跃表，确保 active_patches 槽位零过期）→ Indirect 淘汰 + 建活跃表。
    fn record_meta_passes(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            if let Some(scrolling) = &self.scrolling {
                scrolling.record(
                    device,
                    cb,
                    &[self.gi_set],
                    &[],
                    self.scrolling_groups,
                    Handoff::ComputeReadWrite,
                );
            }
            for wave in 0..self.defrag_waves {
                let handoff = if wave + 1 == self.defrag_waves {
                    Handoff::ComputeIndirectReadWrite
                } else {
                    Handoff::ComputeReadWrite
                };
                self.defrag
                    .record(device, cb, &[self.gi_set], &[], 1, handoff);
            }
            self.eviction.record_indirect(
                device,
                cb,
                &[self.gi_set],
                &[],
                IndirectSlice::new(self.dispatch_args_buf, 16),
                Handoff::ComputeIndirectReadWrite,
            );
        }
    }

    fn record_estimation_chain(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        mark: Option<&FrameMark<'_>>,
    ) {
        if let Some(emissive_plan) = &self.emissive_plan {
            emissive_plan.record(device, cb);
        }
        if let Some(emissive_build) = &self.emissive_build {
            emissive_build.record(device, cb);
        }
        if let Some(emissive_cdf) = &self.emissive_cdf {
            emissive_cdf.record(device, cb);
        }
        if let Some(light_sampling) = &self.light_sampling {
            light_sampling.record(device, cb);
        }
        if let Some(mark) = mark {
            mark.mark(TimestampPoint::GiWorldPrep);
        }
        if let Some(estimation) = &self.estimation {
            estimation.record(device, cb);
        }
        if let Some(bounce_alloc) = &self.bounce_alloc {
            bounce_alloc.record(device, cb);
        }
        if let Some(mark) = mark {
            mark.mark(TimestampPoint::GiEstimate);
        }
        if let Some(spatial_filter) = &self.spatial_filter {
            spatial_filter.record(device, cb);
        }
        if let Some(temporal_filter) = &self.temporal_filter {
            temporal_filter.record(device, cb);
        }
        if let Some(mark) = mark {
            mark.mark(TimestampPoint::GiWorldFilter);
        }
        if let Some(screen_guide) = &self.screen_guide {
            screen_guide.record(device, cb);
        }
        if let Some(screen_gather) = &self.screen_gather {
            screen_gather.record(device, cb);
        }
        if let Some(screen_temporal) = &self.screen_temporal {
            screen_temporal.record(device, cb);
        }
        for denoise in &self.denoise {
            denoise.record(device, cb);
        }
        if let Some(upsample) = &self.upsample {
            upsample.record(device, cb);
        }
    }

    /// 帧末异步回读拷贝：`ring`（48B）+ `counters`（96B）+ `emissive_meta`（16B）→ `stats_readback`（160B）。
    fn record_stats_readback(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::COMPUTE_SHADER
                    | vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::SHADER_WRITE | vk::AccessFlags::TRANSFER_WRITE,
                dst_stage: vk::PipelineStageFlags::TRANSFER,
                dst_access: vk::AccessFlags::TRANSFER_READ,
            }
            .record(device, cb);
            let ring_copy = vk::BufferCopy::default()
                .src_offset(0)
                .dst_offset(0)
                .size(RING_CONFIG_SIZE);
            device.cmd_copy_buffer(
                cb,
                self.ring_buf,
                self.stats_readback_buf,
                std::slice::from_ref(&ring_copy),
            );
            let counters_copy = vk::BufferCopy::default()
                .src_offset(0)
                .dst_offset(RING_CONFIG_SIZE)
                .size(GI_COUNTERS_SIZE);
            device.cmd_copy_buffer(
                cb,
                self.counters_buf,
                self.stats_readback_buf,
                std::slice::from_ref(&counters_copy),
            );
            let emissive_copy = vk::BufferCopy::default()
                .src_offset(GI_EMISSIVE_META_OFFSET)
                .dst_offset(RING_CONFIG_SIZE + GI_COUNTERS_SIZE)
                .size(GI_EMISSIVE_META_SIZE);
            device.cmd_copy_buffer(
                cb,
                self.dispatch_args_buf,
                self.stats_readback_buf,
                std::slice::from_ref(&emissive_copy),
            );
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::TRANSFER_WRITE,
                dst_stage: vk::PipelineStageFlags::HOST,
                dst_access: vk::AccessFlags::HOST_READ,
            }
            .record(device, cb);
        }
    }
}
