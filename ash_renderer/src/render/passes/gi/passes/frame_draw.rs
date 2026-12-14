//! ④.5 段 GI 帧录制束（[`GiFrameDraw`]）：GPU 计数清零 → 世界准备/分配/估计/滤波 →
//! 屏幕消费链 → 144B 异步统计回读拷贝 + 末段屏障。

use ash::{vk, Device};

use crate::render::core::binding::set_layout::DescSet;
use crate::render::core::device::barrier::MemoryBarrierDesc;
use crate::render::core::record::compute::{ComputeHandles, Handoff};
use crate::render::passes::gi::resources::{
    GI_COUNTERS_SIZE, GI_EMISSIVE_COUNTER_WORD, RING_CONFIG_SIZE,
};
use crate::render::stats::perf_ledger::{FrameMark, TimestampPoint};

use super::debug_view::GiViewDraw;
use super::emissive::{GiEmissiveBuildDraw, GiLightSampleDraw};
use super::estimation::{GiBounceAllocDraw, GiEstimationDraw};
use super::screen_chain::{GiDenoiseDraw, GiScreenGatherDraw, GiUpsampleDraw};
use super::world_filter::{GiSpatialFilterDraw, GiTemporalFilterDraw};
use super::world_prep::GiAllocDraw;

/// ④.5 段 GI 帧录制束（GI 关或冻结时为 None）。
pub struct GiFrameDraw {
    pub world_side: bool,
    pub scrolling: Option<ComputeHandles>,
    pub scrolling_groups: u32,
    pub eviction: ComputeHandles,
    pub eviction_groups: u32,
    pub defrag: ComputeHandles,
    pub defrag_waves: u32,
    pub alloc: Option<GiAllocDraw>,
    pub emissive_build: Option<GiEmissiveBuildDraw>,
    pub light_sampling: Option<GiLightSampleDraw>,
    pub estimation: Option<GiEstimationDraw>,
    pub bounce_alloc: Option<GiBounceAllocDraw>,
    pub spatial_filter: Option<GiSpatialFilterDraw>,
    pub temporal_filter: Option<GiTemporalFilterDraw>,
    pub screen_gather: Option<GiScreenGatherDraw>,
    pub denoise: Vec<GiDenoiseDraw>,
    pub upsample: Option<GiUpsampleDraw>,
    pub gi_set: DescSet,
    pub view: Option<GiViewDraw>,
    pub(crate) ring_buf: vk::Buffer,
    pub(crate) counters_buf: vk::Buffer,
    pub(crate) stats_readback_buf: vk::Buffer,
    pub(crate) keep_emissive_counter: bool,
    pub(crate) keep_stats_counters: bool,
}

impl GiFrameDraw {
    /// 录制完整 ④.5 段：GPU 清计数 → 世界准备/分配/估计/滤波 → 屏幕链 → 144B 异步回读拷贝 + 屏障。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer, mark: &FrameMark<'_>) {
        self.record_clear_counters(device, cb);
        if self.world_side {
            self.record_meta_passes(device, cb);
        }
        if let Some(alloc) = &self.alloc {
            alloc.record(device, cb, self.gi_set);
        }
        self.record_estimation_chain(device, cb, mark);
        self.record_stats_readback(device, cb);
        unsafe { Handoff::ComputeFragmentRead.barrier().record(device, cb) };
    }

    /// GPU 侧 `vkCmdFillBuffer` 清零本帧槽计数器（按需保留自发光条数和全池统计段）。
    fn record_clear_counters(&self, device: &Device, cb: vk::CommandBuffer) {
        let emissive_off = GI_EMISSIVE_COUNTER_WORD as u64 * 4;
        let stats_off = 16u64 * 4;
        unsafe {
            match (self.keep_emissive_counter, self.keep_stats_counters) {
                (false, false) => {
                    device.cmd_fill_buffer(cb, self.counters_buf, 0, GI_COUNTERS_SIZE, 0);
                }
                (true, false) => {
                    device.cmd_fill_buffer(cb, self.counters_buf, 0, emissive_off, 0);
                    let tail_off = emissive_off + 4;
                    device.cmd_fill_buffer(
                        cb,
                        self.counters_buf,
                        tail_off,
                        GI_COUNTERS_SIZE - tail_off,
                        0,
                    );
                }
                (false, true) => {
                    device.cmd_fill_buffer(cb, self.counters_buf, 0, stats_off, 0);
                }
                (true, true) => {
                    device.cmd_fill_buffer(cb, self.counters_buf, 0, emissive_off, 0);
                    let tail_off = emissive_off + 4;
                    device.cmd_fill_buffer(
                        cb,
                        self.counters_buf,
                        tail_off,
                        stats_off - tail_off,
                        0,
                    );
                }
            }
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::TRANSFER_WRITE,
                dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER,
                dst_access: vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
            }
            .record(device, cb);
        }
    }

    fn record_meta_passes(&self, device: &Device, cb: vk::CommandBuffer) {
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
        self.eviction.record(
            device,
            cb,
            &[self.gi_set],
            &[],
            self.eviction_groups,
            Handoff::ComputeReadWrite,
        );
        for _ in 0..self.defrag_waves {
            self.defrag.record(
                device,
                cb,
                &[self.gi_set],
                &[],
                1,
                Handoff::ComputeReadWrite,
            );
        }
    }

    fn record_estimation_chain(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        mark: &FrameMark<'_>,
    ) {
        if let Some(emissive_build) = &self.emissive_build {
            emissive_build.record(device, cb);
        }
        if let Some(light_sampling) = &self.light_sampling {
            light_sampling.record(device, cb);
        }
        mark.mark(TimestampPoint::GiWorldPrep);
        if let Some(estimation) = &self.estimation {
            estimation.record(device, cb);
        }
        if let Some(bounce_alloc) = &self.bounce_alloc {
            bounce_alloc.record(device, cb);
        }
        mark.mark(TimestampPoint::GiEstimate);
        if let Some(spatial_filter) = &self.spatial_filter {
            spatial_filter.record(device, cb);
        }
        if let Some(temporal_filter) = &self.temporal_filter {
            temporal_filter.record(device, cb);
        }
        mark.mark(TimestampPoint::GiWorldFilter);
        if let Some(screen_gather) = &self.screen_gather {
            screen_gather.record(device, cb);
        }
        for denoise in &self.denoise {
            denoise.record(device, cb);
        }
        if let Some(upsample) = &self.upsample {
            upsample.record(device, cb);
        }
    }

    /// 帧末异步回读拷贝：`ring`（48B）+ `counters`（96B）→ `stats_readback`（144B），供下一轮 fence 后无阻塞收割。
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
