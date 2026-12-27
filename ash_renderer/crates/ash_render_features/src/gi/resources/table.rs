//! 表面缓存常驻表：全部大块 GPU 表落在 `BufferRole::DeviceStorage`（VRAM `DEVICE_LOCAL`），
//! 建表期一次性 GPU `vkCmdFillBuffer` 清零/填哨兵；主机可见区仅保留 320B UBO、16 KiB 光源表
//! 与 160B 异步统计回读环。

use std::time::Instant;

use ash::{vk, Device};
use bevy::log::info;

use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
use ash_render_core::core::binding::set_layout::{DescSet, SetLayoutDesc};
use ash_render_core::core::binding::table::Table;
use ash_render_core::core::device::buffer::{
    BufferHandle, BufferRole, FrameParity, FrameRings, GpuBuffer, ResidentBuffer, ResidentUsage,
};
use ash_render_core::core::device::one_shot_readback::fill_device_buffer_ranges;
use crate::gi::config::{GiGateSnapshot, SurfaceCacheConfig};
use ash_render_core::resident::tables::light_record::{LightRecord, LIGHT_RECORD_SIZE};
use ash_render_core::{core::device::context::Context, core::device::context::MAX_FRAMES_IN_FLIGHT};

use super::table_schema::{
    gi_frame_after_submission, misc_table_bytes, patch_table_bytes, resolve_probe_gi_frame,
    GiEmissiveBuildStat, SubmittedGiFrame, SurfaceCacheMemory, GI_BOUNCE_REQUEST_CAPACITY,
    GI_BOUNCE_REQUEST_SIZE, GI_COUNTERS_SIZE, GI_COUNTER_WORDS, GI_DISPATCH_ARGS_SIZE,
    GI_EMISSIVE_CAPACITY, GI_EMISSIVE_CDF_SIZE, GI_EMISSIVE_CHUNK_CAPACITY,
    GI_EMISSIVE_CHUNK_SIZE, GI_EMISSIVE_META_WORDS, GI_EMISSIVE_TRIANGLE_SIZE, GI_LIGHT_CAPACITY,
    GI_LIGHT_SAMPLE_CAPACITY, GI_LIGHT_SAMPLE_SIZE, GI_PATCH_DIRTY_CAPACITY, GI_PATCH_DIRTY_SIZE,
    GI_SET_DESC, RING_CONFIG_SIZE, RING_CONFIG_WORDS, STATS_READBACK_SIZE,
};
use super::uniforms::{
    initial_uniforms_for, pack_surface_cache_uniforms, SurfaceCacheUniformsData, GI_UBO_SIZE,
    PATCH_GEOMETRY_SIZE, PATCH_IRRADIANCE_SIZE, PATCH_STATISTICS_SIZE,
};

/// 表面缓存常驻表与描述符集（全部 GPU 工作表位于 `DEVICE_LOCAL` 显存）。
pub struct SurfaceCacheTable {
    device: Device,
    config: SurfaceCacheConfig,
    layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    /// 主机可写每帧 UBO（320B × 2）。
    ubos: FrameRings,
    /// 以下全部为 `BufferRole::DeviceStorage`（VRAM `DEVICE_LOCAL`）。
    cell_patch: ResidentBuffer,
    cell_marks: ResidentBuffer,
    patch_geometry: ResidentBuffer,
    patch_irradiance: FrameParity,
    filtered_irradiance0: ResidentBuffer,
    filtered_irradiance1: ResidentBuffer,
    patch_statistics: ResidentBuffer,
    patch_cell: ResidentBuffer,
    ring: ResidentBuffer,
    counters: FrameRings,
    /// 主机每帧写入的活灯紧凑表（16 KiB × 2，`BufferRole::Storage`）。
    gi_lights: FrameRings,
    /// GPU 专用表（`BufferRole::DeviceStorage` / `BufferRole::ShadowCounts`）。
    light_samples: FrameRings,
    emissive_triangles: ResidentBuffer,
    emissive_chunks: ResidentBuffer,
    emissive_cdf: ResidentBuffer,
    patch_dirty: FrameRings,
    bounce_requests: FrameRings,
    active_patches: ResidentBuffer,
    dispatch_args: ResidentBuffer,
    /// 每帧末 GPU `cmd_copy_buffer` 拷回的 160B 异步统计环（`ring` 48B + `counters` 96B + `emissive_meta` 16B）。
    stats_readback: FrameRings,
    /// 对应帧槽是否已经录过统计回读拷贝（fence 等完后才读，避免首帧读 0 覆盖）。
    stats_recorded: [bool; MAX_FRAMES_IN_FLIGHT],
    /// 最近已完成帧槽的 CPU 缓存快照（零阻塞、零未完成竞态）。
    cached_ring: [u32; RING_CONFIG_WORDS],
    cached_counters: [u32; GI_COUNTER_WORDS],
    cached_emissive_meta: [u32; GI_EMISSIVE_META_WORDS],
    submitted_gi: Option<SubmittedGiFrame>,
    /// 最近一次完整提交的 GI 帧（冻结态保活，仅在关档/重建/卸载时清空，供稳态诊断探针复用）。
    last_full_gi: Option<SubmittedGiFrame>,
    last_uniform_slot: Option<usize>,
    prepared_frame_index: [u32; MAX_FRAMES_IN_FLIGHT],
    gate: GiGateSnapshot,
    emissive_build: GiEmissiveBuildStat,
    /// 复用的光源打包暂存字节缓冲（按当帧活跃灯数增长，消除每帧 16 KiB 固定栈清零）。
    light_upload_scratch: Vec<u8>,
    memory: SurfaceCacheMemory,
}

impl Table for SurfaceCacheTable {
    const DESC: &'static SetLayoutDesc = &GI_SET_DESC;
}

impl SurfaceCacheTable {
    #[must_use]
    pub fn gate(&self) -> GiGateSnapshot {
        self.gate
    }

    #[must_use]
    pub fn emissive_build_stat(&self) -> GiEmissiveBuildStat {
        self.emissive_build
    }

    pub fn note_emissive_build(&mut self, changed: u32) {
        self.emissive_build.note(changed);
    }

    pub fn publish_gate(&mut self, snapshot: GiGateSnapshot) {
        self.gate = snapshot;
    }

    /// 建全部常驻表并通过一次 GPU `vkCmdFillBuffer` 初始化为确定值。
    pub fn new(
        ctx: &Context,
        config: SurfaceCacheConfig,
        layout: vk::DescriptorSetLayout,
    ) -> Result<Self> {
        let problems = config.problems();
        if !problems.is_empty() {
            return Err(VulkanError::Init(format!(
                "表面缓存规格非法：{}",
                problems.join("；")
            )));
        }
        let device = &ctx.device;
        let contract = ctx.memory_contract();
        let cell_bytes = config.cell_count() * 4;
        let capacity = u64::from(config.capacity);
        let patch_bytes = patch_table_bytes(capacity);
        let irradiance_bytes = capacity * PATCH_IRRADIANCE_SIZE;
        let started = Instant::now();

        let cell_patch = ResidentBuffer::create(
            device,
            contract,
            cell_bytes,
            BufferRole::DeviceStorage,
            ResidentUsage::GpuSlotLifecycle,
        )?;
        let cell_marks = ResidentBuffer::create(
            device,
            contract,
            cell_bytes,
            BufferRole::DeviceStorage,
            ResidentUsage::GpuEpochTag,
        )?;
        let patch_geometry = ResidentBuffer::create(
            device,
            contract,
            capacity * PATCH_GEOMETRY_SIZE,
            BufferRole::DeviceStorage,
            ResidentUsage::GpuSlotLifecycle,
        )?;
        let patch_irradiance = FrameParity::new(
            device,
            contract,
            irradiance_bytes,
            BufferRole::DeviceStorage,
        )?;
        let filtered_irradiance0 = ResidentBuffer::create(
            device,
            contract,
            irradiance_bytes,
            BufferRole::DeviceStorage,
            ResidentUsage::GpuFrameRewrite,
        )?;
        let filtered_irradiance1 = ResidentBuffer::create(
            device,
            contract,
            irradiance_bytes,
            BufferRole::DeviceStorage,
            ResidentUsage::GpuFrameRewrite,
        )?;
        let patch_statistics = ResidentBuffer::create(
            device,
            contract,
            capacity * PATCH_STATISTICS_SIZE,
            BufferRole::DeviceStorage,
            ResidentUsage::GpuSlotLifecycle,
        )?;
        let patch_cell = ResidentBuffer::create(
            device,
            contract,
            capacity * 4,
            BufferRole::DeviceStorage,
            ResidentUsage::GpuSlotLifecycle,
        )?;
        let ring = ResidentBuffer::create(
            device,
            contract,
            RING_CONFIG_SIZE,
            BufferRole::DeviceStorage,
            ResidentUsage::GpuRingCursor,
        )?;

        let mut ubos = FrameRings::new(device, contract, GI_UBO_SIZE, BufferRole::FrameUniform)?;
        let initial = pack_surface_cache_uniforms(&initial_uniforms_for(config));
        for ubo in ubos.iter_mut() {
            ubo.write(0, &initial)?;
        }
        let counters = FrameRings::new(
            device,
            contract,
            GI_COUNTERS_SIZE,
            BufferRole::DeviceStorage,
        )?;
        let gi_lights_bytes = u64::from(GI_LIGHT_CAPACITY) * LIGHT_RECORD_SIZE;
        let mut gi_lights =
            FrameRings::new(device, contract, gi_lights_bytes, BufferRole::Storage)?;
        for buffer in gi_lights.iter_mut() {
            buffer.write(0, &vec![0u8; gi_lights_bytes as usize])?;
        }
        let light_sample_bytes = u64::from(GI_LIGHT_SAMPLE_CAPACITY) * GI_LIGHT_SAMPLE_SIZE;
        let light_samples =
            FrameRings::new(device, contract, light_sample_bytes, BufferRole::DeviceStorage)?;
        let emissive_bytes = u64::from(GI_EMISSIVE_CAPACITY) * GI_EMISSIVE_TRIANGLE_SIZE;
        let emissive_triangles = ResidentBuffer::create(
            device,
            contract,
            emissive_bytes,
            BufferRole::DeviceStorage,
            ResidentUsage::GpuFrameRewrite,
        )?;
        let chunk_bytes = u64::from(GI_EMISSIVE_CHUNK_CAPACITY) * GI_EMISSIVE_CHUNK_SIZE;
        let emissive_chunks = ResidentBuffer::create(
            device,
            contract,
            chunk_bytes,
            BufferRole::DeviceStorage,
            ResidentUsage::GpuFrameRewrite,
        )?;
        let emissive_cdf = ResidentBuffer::create(
            device,
            contract,
            GI_EMISSIVE_CDF_SIZE,
            BufferRole::DeviceStorage,
            ResidentUsage::GpuFrameRewrite,
        )?;
        let dirty_bytes = u64::from(GI_PATCH_DIRTY_CAPACITY) * GI_PATCH_DIRTY_SIZE;
        let mut patch_dirty =
            FrameRings::new(device, contract, dirty_bytes, BufferRole::Storage)?;
        for buffer in patch_dirty.iter_mut() {
            buffer.write(0, &vec![0u8; dirty_bytes as usize])?;
        }
        let request_bytes = u64::from(GI_BOUNCE_REQUEST_CAPACITY) * GI_BOUNCE_REQUEST_SIZE;
        let bounce_requests =
            FrameRings::new(device, contract, request_bytes, BufferRole::DeviceStorage)?;
        let active_patches = ResidentBuffer::create(
            device,
            contract,
            capacity * 4,
            BufferRole::DeviceStorage,
            ResidentUsage::GpuFrameRewrite,
        )?;
        let dispatch_args = ResidentBuffer::create(
            device,
            contract,
            GI_DISPATCH_ARGS_SIZE,
            BufferRole::ShadowCounts,
            ResidentUsage::GpuRingCursor,
        )?;
        let mut stats_readback =
            FrameRings::new(device, contract, STATS_READBACK_SIZE, BufferRole::Readback)?;
        for buffer in stats_readback.iter_mut() {
            buffer.write(0, &[0u8; STATS_READBACK_SIZE as usize])?;
        }

        // 一次 GPU cmd_fill_buffer 写满全部 DEVICE_LOCAL 表：cell_patch / patch_cell 填 INVALID，
        // dispatch_args 的三组 indirect (y=1, z=1) 独立区间初始化，其余清 0。
        let da = dispatch_args.buffer().raw();
        let mut fills = vec![
            (cell_patch.buffer().raw(), 0, vk::WHOLE_SIZE, 0xFFFF_FFFFu32),
            (cell_marks.buffer().raw(), 0, vk::WHOLE_SIZE, 0),
            (patch_geometry.buffer().raw(), 0, vk::WHOLE_SIZE, 0),
            (patch_irradiance.raw(0).raw(), 0, vk::WHOLE_SIZE, 0),
            (patch_irradiance.raw(1).raw(), 0, vk::WHOLE_SIZE, 0),
            (filtered_irradiance0.buffer().raw(), 0, vk::WHOLE_SIZE, 0),
            (filtered_irradiance1.buffer().raw(), 0, vk::WHOLE_SIZE, 0),
            (patch_statistics.buffer().raw(), 0, vk::WHOLE_SIZE, 0),
            (patch_cell.buffer().raw(), 0, vk::WHOLE_SIZE, 0xFFFF_FFFFu32),
            (ring.buffer().raw(), 0, vk::WHOLE_SIZE, 0),
            (emissive_triangles.buffer().raw(), 0, vk::WHOLE_SIZE, 0),
            (emissive_chunks.buffer().raw(), 0, vk::WHOLE_SIZE, 0),
            (emissive_cdf.buffer().raw(), 0, vk::WHOLE_SIZE, 0),
            (active_patches.buffer().raw(), 0, vk::WHOLE_SIZE, 0),
            (da, 0, 4, 0),
            (da, 4, 8, 1),
            (da, 12, 8, 0),
            (da, 20, 8, 1),
            (da, 28, 8, 0),
            (da, 36, 8, 1),
            (da, 44, 20, 0),
        ];
        for frame in 0..MAX_FRAMES_IN_FLIGHT {
            fills.push((counters.raw(frame).raw(), 0, vk::WHOLE_SIZE, 0));
            fills.push((light_samples.raw(frame).raw(), 0, vk::WHOLE_SIZE, 0));
            fills.push((bounce_requests.raw(frame).raw(), 0, vk::WHOLE_SIZE, 0));
        }
        fill_device_buffer_ranges(ctx, &fills)?;
        let init_millis = started.elapsed().as_secs_f32() * 1000.0;

        let mut this = Self {
            device: ctx.device.clone(),
            config,
            layout,
            pool: vk::DescriptorPool::null(),
            sets: Vec::new(),
            ubos,
            cell_patch,
            cell_marks,
            patch_geometry,
            patch_irradiance,
            filtered_irradiance0,
            filtered_irradiance1,
            patch_statistics,
            patch_cell,
            ring,
            counters,
            gi_lights,
            light_samples,
            emissive_triangles,
            emissive_chunks,
            emissive_cdf,
            patch_dirty,
            bounce_requests,
            active_patches,
            dispatch_args,
            stats_readback,
            stats_recorded: [false; MAX_FRAMES_IN_FLIGHT],
            cached_ring: [0; RING_CONFIG_WORDS],
            cached_counters: [0; GI_COUNTER_WORDS],
            cached_emissive_meta: [0; GI_EMISSIVE_META_WORDS],
            submitted_gi: None,
            last_full_gi: None,
            last_uniform_slot: None,
            prepared_frame_index: [0; MAX_FRAMES_IN_FLIGHT],
            gate: GiGateSnapshot::default(),
            emissive_build: GiEmissiveBuildStat::default(),
            light_upload_scratch: Vec::new(),
            memory: SurfaceCacheMemory {
                cell_bytes: cell_bytes * 2,
                patch_bytes,
                misc_bytes: misc_table_bytes(capacity),
            },
        };
        this.build_sets(ctx)?;
        info!(
            "表面缓存表就绪（DEVICE_LOCAL 显存）: cell 双表 {:.1} MiB ×2 + patch {:.1} MiB（池 {}）+ GPU 清零 {:.2} ms",
            cell_bytes as f64 / (1024.0 * 1024.0),
            patch_bytes as f64 / (1024.0 * 1024.0),
            this.config.capacity,
            init_millis,
        );
        Ok(this)
    }

    fn build_sets(&mut self, ctx: &Context) -> Result<()> {
        let device = &ctx.device;
        let slots = MAX_FRAMES_IN_FLIGHT as u32;
        let pool_sizes = GI_SET_DESC.pool_sizes_vec(slots);
        self.pool = unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(slots)
                    .pool_sizes(&pool_sizes),
                None,
            )?
        };
        let layouts = vec![self.layout; MAX_FRAMES_IN_FLIGHT];
        self.sets = match unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.pool)
                    .set_layouts(&layouts),
            )
        } {
            Ok(sets) => sets,
            Err(e) => {
                unsafe { device.destroy_descriptor_pool(self.pool, None) };
                self.pool = vk::DescriptorPool::null();
                return Err(e.into());
            }
        };
        for (frame, set) in self.sets.iter().enumerate() {
            let mut writer = DescriptorWriter::new(&GI_SET_DESC, *set);
            writer
                .buffer(0, self.cell_patch.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(1, self.cell_marks.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(2, self.patch_geometry.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(3, self.patch_irradiance.raw(0), 0, vk::WHOLE_SIZE)
                .buffer(4, self.patch_irradiance.raw(1), 0, vk::WHOLE_SIZE)
                .buffer(5, self.patch_statistics.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(6, self.patch_cell.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(7, self.ring.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(8, self.counters.raw(frame), 0, vk::WHOLE_SIZE)
                .buffer(9, self.ubos.raw(frame), 0, GI_UBO_SIZE)
                .buffer(10, self.gi_lights.raw(frame), 0, vk::WHOLE_SIZE)
                .buffer(11, self.light_samples.raw(frame), 0, vk::WHOLE_SIZE)
                .buffer(12, self.emissive_triangles.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(13, self.bounce_requests.raw(frame), 0, vk::WHOLE_SIZE)
                .buffer(14, self.filtered_irradiance0.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(15, self.filtered_irradiance1.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(16, self.emissive_chunks.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(17, self.patch_dirty.raw(frame), 0, vk::WHOLE_SIZE)
                .buffer(18, self.active_patches.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(19, self.dispatch_args.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(20, self.emissive_cdf.buffer(), 0, vk::WHOLE_SIZE);
            writer.submit(device)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn config(&self) -> SurfaceCacheConfig {
        self.config
    }

    #[must_use]
    pub fn memory(&self) -> SurfaceCacheMemory {
        self.memory
    }

    #[must_use]
    pub fn submitted_gi_slot(&self) -> Option<usize> {
        self.submitted_gi.map(|frame| frame.slot)
    }

    #[must_use]
    pub fn submitted_gi_frame(&self) -> Option<SubmittedGiFrame> {
        self.submitted_gi
    }

    /// 供诊断探针读取的活跃 GI 帧元数据：活跃帧直返当帧，静态冻结态回退 `last_full_gi` 并标 `frozen = true`。
    #[must_use]
    pub fn active_gi_frame(&self) -> Option<(SubmittedGiFrame, bool)> {
        resolve_probe_gi_frame(self.submitted_gi, self.last_full_gi, self.gate.frozen)
    }

    pub fn invalidate_frame_submission(&mut self) {
        self.submitted_gi = None;
    }

    /// GI 关档或无相机重置时清空历史完整帧记录，禁止探针在非激活态读旧数据。
    pub fn clear_last_full_gi(&mut self) {
        self.last_full_gi = None;
    }

    pub fn mark_frame_submitted(
        &mut self,
        slot: usize,
        has_gi: bool,
        normal_source: u32,
        has_estimation: bool,
        has_scgi: bool,
        extent: vk::Extent2D,
    ) {
        if has_gi {
            self.stats_recorded[slot] = true;
        }
        let next = gi_frame_after_submission(
            SubmittedGiFrame {
                slot,
                frame_index: self.prepared_frame_index[slot],
                normal_source,
                has_estimation,
                has_scgi,
                extent: [extent.width, extent.height],
            },
            has_gi,
        );
        self.submitted_gi = next;
        if let Some(full) = next {
            self.last_full_gi = Some(full);
        }
    }

    /// 帧槽 fence 等完后调用：消费并清位该槽的 160B 异步统计拷贝，防止关态/冻结帧重复收割旧值。
    pub fn harvest_slot_stats(&mut self, slot: usize) -> Result<()> {
        if !std::mem::take(&mut self.stats_recorded[slot]) {
            return Ok(());
        }
        let mut raw = [0u8; STATS_READBACK_SIZE as usize];
        self.stats_readback.slot(slot).read(0, &mut raw)?;
        for (i, w) in self.cached_ring.iter_mut().enumerate() {
            let off = i * 4;
            *w = u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
        }
        let counters_base = RING_CONFIG_SIZE as usize;
        for (i, w) in self.cached_counters.iter_mut().enumerate() {
            let off = counters_base + i * 4;
            *w = u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
        }
        let emissive_base = (RING_CONFIG_SIZE + GI_COUNTERS_SIZE) as usize;
        for (i, w) in self.cached_emissive_meta.iter_mut().enumerate() {
            let off = emissive_base + i * 4;
            *w = u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
        }
        Ok(())
    }

    /// 场景卸载后清零全部 CPU 缓存统计与待收割标志，杜绝旧场景读数串味到新场景。
    pub fn reset_cached_stats(&mut self) {
        self.stats_recorded = [false; MAX_FRAMES_IN_FLIGHT];
        self.cached_ring = [0; RING_CONFIG_WORDS];
        self.cached_counters = [0; GI_COUNTER_WORDS];
        self.cached_emissive_meta = [0; GI_EMISSIVE_META_WORDS];
        self.submitted_gi = None;
        self.last_full_gi = None;
        self.last_uniform_slot = None;
        self.gate = GiGateSnapshot::default();
        self.emissive_build = GiEmissiveBuildStat::default();
    }

    /// 最近已完成帧槽的 ring 配置快照（零阻塞、无竞态）。
    #[must_use]
    pub fn cached_ring(&self) -> [u32; RING_CONFIG_WORDS] {
        self.cached_ring
    }

    /// 最近已完成帧槽的计数器快照（零阻塞、无竞态）。
    #[must_use]
    pub fn cached_counters(&self) -> [u32; GI_COUNTER_WORDS] {
        self.cached_counters
    }

    /// 最近已完成帧槽的自发光元数据 `[total, overflow, culled, 0]`。
    #[must_use]
    pub fn cached_emissive_meta(&self) -> [u32; GI_EMISSIVE_META_WORDS] {
        self.cached_emissive_meta
    }

    /// GPU-driven Indirect Dispatch 参数缓冲原始句柄。
    #[must_use]
    pub fn dispatch_args_buf(&self) -> vk::Buffer {
        self.dispatch_args.buffer().raw()
    }

    /// 自发光功率前缀和 CDF 常驻缓冲原始句柄（用于清空态归零总功率槽）。
    #[must_use]
    pub fn emissive_cdf_buf(&self) -> vk::Buffer {
        self.emissive_cdf.buffer().raw()
    }

    #[must_use]
    pub fn set(&self, frame: usize) -> DescSet {
        DescSet::new(Self::DESC, self.sets[frame])
    }

    /// 供只读消费方（如透明前向）获取 GI 表描述符集：冻结态复用最后写入 UBO 的帧槽，消除双槽奇偶闪烁。
    #[must_use]
    pub fn read_set(&self, slot: usize, frozen: bool) -> DescSet {
        let idx = if frozen {
            self.last_uniform_slot.unwrap_or(slot)
        } else {
            slot
        };
        self.set(idx)
    }

    pub fn write_uniforms(&mut self, frame: usize, data: &SurfaceCacheUniformsData) -> Result<()> {
        let bytes = pack_surface_cache_uniforms(data);
        self.ubos.slot_mut(frame).write(0, &bytes)?;
        self.prepared_frame_index[frame] = data.frame_index;
        self.last_uniform_slot = Some(frame);
        Ok(())
    }

    /// 按当帧活跃光源数量复用暂存缓冲写入紧凑光源表（着色器仅按 `light_count` 读取前缀，免去每帧 16 KiB 栈清零）。
    pub fn write_gi_lights(&mut self, slot: usize, lights: &[LightRecord]) -> Result<()> {
        if lights.len() > GI_LIGHT_CAPACITY as usize {
            return Err(VulkanError::Init(format!(
                "光源紧凑表超出容量：{} > {}",
                lights.len(),
                GI_LIGHT_CAPACITY
            )));
        }
        if lights.is_empty() {
            return Ok(());
        }
        let active_bytes = lights.len() * LIGHT_RECORD_SIZE as usize;
        self.light_upload_scratch.clear();
        self.light_upload_scratch.reserve(active_bytes);
        for record in lights {
            self.light_upload_scratch.extend_from_slice(&record.pack());
        }
        self.gi_lights
            .slot_mut(slot)
            .write(0, &self.light_upload_scratch)
    }

    /// 写入本帧移动物体新旧两态世界包围球（加体素安全边距），供 estimation 温和回退邻域计数。
    pub fn write_patch_dirty(
        &mut self,
        slot: usize,
        bounds: &[[f32; 4]],
        margin: f32,
    ) -> Result<u32> {
        let count = bounds.len().min(GI_PATCH_DIRTY_CAPACITY as usize);
        if count == 0 {
            return Ok(0);
        }
        let mut bytes = [0u8; (GI_PATCH_DIRTY_CAPACITY as usize) * (GI_PATCH_DIRTY_SIZE as usize)];
        for (i, &[cx, cy, cz, r]) in bounds.iter().take(count).enumerate() {
            let base = i * GI_PATCH_DIRTY_SIZE as usize;
            let vals = [cx, cy, cz, r + margin];
            for (k, v) in vals.into_iter().enumerate() {
                bytes[base + k * 4..base + (k + 1) * 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        self.patch_dirty
            .slot_mut(slot)
            .write(0, &bytes[..count * GI_PATCH_DIRTY_SIZE as usize])?;
        Ok(count as u32)
    }

    pub fn ubo(&mut self, frame: usize) -> &mut GpuBuffer {
        self.ubos.slot_mut(frame)
    }

    #[must_use]
    pub fn ubo_ref(&self, frame: usize) -> &GpuBuffer {
        self.ubos.slot(frame)
    }

    /// 供 `GiFrameDraw::record` 执行 GPU 侧计数清零与末段 160B 异步统计回读拷贝。
    #[must_use]
    pub fn stats_copy_handles(&self, slot: usize) -> (vk::Buffer, vk::Buffer, vk::Buffer) {
        (
            self.ring.buffer().raw(),
            self.counters.raw(slot).raw(),
            self.stats_readback.raw(slot).raw(),
        )
    }

    /// 以下句柄供低频 BRP 诊断通过 `OneShotReadback` 按需回读 `DEVICE_LOCAL` 显存。
    #[must_use]
    pub fn ring_handle(&self) -> BufferHandle {
        self.ring.buffer()
    }
    #[must_use]
    pub fn cell_patch_handle(&self) -> BufferHandle {
        self.cell_patch.buffer()
    }
    #[must_use]
    pub fn patch_cell_handle(&self) -> BufferHandle {
        self.patch_cell.buffer()
    }
    #[must_use]
    pub fn patch_geometry_handle(&self) -> BufferHandle {
        self.patch_geometry.buffer()
    }
    #[must_use]
    pub fn patch_statistics_handle(&self) -> BufferHandle {
        self.patch_statistics.buffer()
    }
    #[must_use]
    pub fn patch_irradiance0_handle(&self) -> BufferHandle {
        self.patch_irradiance.raw(0)
    }
    #[must_use]
    pub fn patch_irradiance1_handle(&self) -> BufferHandle {
        self.patch_irradiance.raw(1)
    }
    #[must_use]
    pub fn filtered_irradiance0_handle(&self) -> BufferHandle {
        self.filtered_irradiance0.buffer()
    }
    #[must_use]
    pub fn filtered_irradiance1_handle(&self) -> BufferHandle {
        self.filtered_irradiance1.buffer()
    }
    #[must_use]
    pub fn light_samples_handle(&self, slot: usize) -> BufferHandle {
        self.light_samples.raw(slot)
    }
}

impl Drop for SurfaceCacheTable {
    fn drop(&mut self) {
        unsafe {
            if self.pool != vk::DescriptorPool::null() {
                self.device.destroy_descriptor_pool(self.pool, None);
            }
        }
    }
}
