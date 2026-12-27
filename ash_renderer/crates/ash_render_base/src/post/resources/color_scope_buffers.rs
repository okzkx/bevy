//! 颜色校验 GPU bins 缓冲资源族与异步帧槽回读器（`ColorScopeReader`）。

use ash::{vk, Device};
use bevy::prelude::Resource;

use ash_render_core::core::binding::descriptor_pool::allocate_descriptor_sets_with_pool;
use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
use ash_render_core::core::binding::set_layout::{
    BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use ash_render_core::core::device::buffer::{BufferHandle, BufferRole, FrameRings, GpuBuffer};
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use ash_render_core::core::frame_pool::FramePool;
use ash_render_core::error::{Result, VulkanError};

use super::super::config::{ColorScopeSnapshot, COLOR_SCOPE_BINS_BYTES};

const COMPUTE: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;

/// 采样 compute 的描述符集：三域纹理 + 两个采样器 + Bloom 参数 UBO + 曝光状态 + bins SSBO。
pub(crate) static COLOR_SCOPE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "color_scope",
    &[
        BindingDesc::new(0, DescKind::SampledImage, COMPUTE),
        BindingDesc::new(1, DescKind::Sampler, COMPUTE),
        BindingDesc::new(2, DescKind::SampledImage, COMPUTE),
        BindingDesc::new(3, DescKind::Sampler, COMPUTE),
        BindingDesc::new(4, DescKind::UniformBuffer, COMPUTE),
        BindingDesc::new(5, DescKind::StorageBuffer, COMPUTE),
        BindingDesc::new(6, DescKind::SampledImage, COMPUTE),
        BindingDesc::new(7, DescKind::StorageBuffer, COMPUTE),
    ],
);

/// 一个帧槽要绑进采样集的既有句柄。
#[derive(Clone, Copy)]
pub(crate) struct ColorScopeBindings {
    pub hdr: vk::ImageView,
    pub blit_sampler: vk::Sampler,
    pub bloom: vk::ImageView,
    pub bloom_sampler: vk::Sampler,
    pub bloom_params: BufferHandle,
    pub exposure_state: BufferHandle,
    pub ldr: vk::ImageView,
}

/// 采样资源族：每帧槽一份 `DeviceStorage` bins、一份 `Readback` 镜像缓冲与描述符集（由 `PostGpu` 独占）。
pub struct ColorScopeTargets {
    device: Device,
    layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    bins: FrameRings,
    /// 按帧槽异步拷贝落点的主机可读镜像缓冲。
    readback_bins: FrameRings,
    sets: Vec<vk::DescriptorSet>,
    bound: Vec<[vk::ImageView; 3]>,
    /// 下一帧提交时将落账的采样帧号（仅在 `on_submitted` 递增）。
    next_frame_index: u64,
    /// 最近一次已提交采样 `(slot, frame_index)`。
    last_submitted: Option<(usize, u64)>,
    /// 位于另一帧槽的上一笔已提交采样，供常规 8 Hz 回读优先复用以避开当帧等待。
    prev_submitted: Option<(usize, u64)>,
    /// 最近一次由用户显式 `once` 触发并成功提交的采样计数（与后台 AutoWB 测光解耦）。
    last_user_once_count: u64,
}

impl Drop for ColorScopeTargets {
    fn drop(&mut self) {
        unsafe {
            if self.pool != vk::DescriptorPool::null() {
                self.device.destroy_descriptor_pool(self.pool, None);
            }
            if self.layout != vk::DescriptorSetLayout::null() {
                self.device.destroy_descriptor_set_layout(self.layout, None);
            }
        }
    }
}

impl ColorScopeTargets {
    /// 建 `DeviceStorage` bins 环、主机 `Readback` 环与描述符布局/池/集。
    ///
    /// # Errors
    /// 布局、池、缓冲或描述符创建失败。
    pub(crate) fn new(ctx: &Context) -> Result<Self> {
        let slots = MAX_FRAMES_IN_FLIGHT;
        let sharing = ctx.sharing_families();
        let bins = FrameRings::with_families(
            &ctx.device,
            ctx.memory_contract(),
            COLOR_SCOPE_BINS_BYTES,
            BufferRole::DeviceStorage,
            &sharing,
        )?;
        let mut readback_bins = FrameRings::with_families(
            &ctx.device,
            ctx.memory_contract(),
            COLOR_SCOPE_BINS_BYTES,
            BufferRole::Readback,
            &sharing,
        )?;
        // 预先清零主机镜像缓冲，确保未采样前读取返回 `magic_ok = false` 的确定性空快照。
        let zero = vec![0u8; COLOR_SCOPE_BINS_BYTES as usize];
        for buf in readback_bins.iter_mut() {
            buf.write(0, &zero)?;
        }
        let layout = COLOR_SCOPE_SET_DESC.create(&ctx.device)?;
        let (pool, sets) = match unsafe {
            allocate_descriptor_sets_with_pool(
                &ctx.device,
                &[(&COLOR_SCOPE_SET_DESC, layout, slots as u32)],
            )
        } {
            Ok(pair) => pair,
            Err(err) => {
                unsafe { ctx.device.destroy_descriptor_set_layout(layout, None) };
                return Err(err);
            }
        };
        Ok(Self {
            device: ctx.device.clone(),
            layout,
            pool,
            bins,
            readback_bins,
            sets,
            bound: vec![[vk::ImageView::null(); 3]; slots],
            next_frame_index: 0,
            last_submitted: None,
            prev_submitted: None,
            last_user_once_count: 0,
        })
    }

    /// 失效已缓存的 HDR/Bloom/LDR 视图绑定，确保 resize 重建目标后重写描述符集。
    pub(crate) fn invalidate_bindings(&mut self) {
        self.bound.fill([vk::ImageView::null(); 3]);
    }

    /// 校验槽号并预取本帧录制使用的采样帧号（不推进提交账本）。
    pub(crate) fn peek_frame_index(&self, slot: usize) -> Result<u64> {
        if slot >= self.bins.len() {
            return Err(VulkanError::Contract(format!(
                "颜色校验 bins 槽 {slot} 越界（共 {}）",
                self.bins.len()
            )));
        }
        Ok(self.next_frame_index)
    }

    /// 仅在 `queue_submit` 成功后推进采样帧号并发布已提交帧槽账本。
    pub(crate) fn mark_submitted(&mut self, slot: usize, is_user_once: bool) {
        if slot >= MAX_FRAMES_IN_FLIGHT {
            return;
        }
        let idx = self.next_frame_index;
        self.next_frame_index = self.next_frame_index.wrapping_add(1);
        if is_user_once {
            self.last_user_once_count = self.next_frame_index;
        }
        if let Some(prev) = self.last_submitted
            && prev.0 != slot
        {
            self.prev_submitted = Some(prev);
        }
        self.last_submitted = Some((slot, idx));
    }

    pub(crate) fn bind_resources(
        &mut self,
        ctx: &Context,
        slot: usize,
        b: &ColorScopeBindings,
    ) -> Result<()> {
        if slot >= self.sets.len() {
            return Err(VulkanError::Contract(format!(
                "颜色校验描述符集槽 {slot} 越界（共 {}）",
                self.sets.len()
            )));
        }
        let want = [b.hdr, b.bloom, b.ldr];
        if self.bound[slot] == want {
            return Ok(());
        }
        let mut writer = DescriptorWriter::new(&COLOR_SCOPE_SET_DESC, self.sets[slot]);
        writer
            .image(0, b.hdr, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .sampler(1, b.blit_sampler)
            .image(2, b.bloom, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .sampler(3, b.bloom_sampler)
            .buffer(4, b.bloom_params, 0, vk::WHOLE_SIZE)
            .buffer(5, b.exposure_state, 0, vk::WHOLE_SIZE)
            .image(6, b.ldr, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .buffer(7, self.bins.raw(slot), 0, vk::WHOLE_SIZE);
        writer.submit(&ctx.device)?;
        self.bound[slot] = want;
        Ok(())
    }

    #[must_use]
    pub(crate) fn set(&self, slot: usize) -> DescSet {
        DescSet::new(&COLOR_SCOPE_SET_DESC, self.sets[slot])
    }

    #[must_use]
    pub(crate) fn bins(&self, slot: usize) -> &GpuBuffer {
        self.bins.slot(slot)
    }

    #[must_use]
    pub(crate) fn readback_buffer(&self, slot: usize) -> BufferHandle {
        self.readback_bins.raw(slot)
    }

    #[must_use]
    pub(crate) fn layout(&self) -> SetLayout {
        SetLayout::new(&COLOR_SCOPE_SET_DESC, self.layout)
    }

    /// 已正式提交的采样帧计数（尚无采样时为 0）。
    #[must_use]
    pub fn submitted_count(&self) -> u64 {
        self.next_frame_index
    }

    /// 最近一次由用户显式 `once` 触发的采样计数（0 表示尚无用户 `once` 请求）。
    #[must_use]
    pub fn last_user_once_count(&self) -> u64 {
        self.last_user_once_count
    }

    /// 最近一次已提交采样帧号（尚无采样时为 `None`）。
    #[must_use]
    pub fn last_submitted_frame(&self) -> Option<u64> {
        self.last_submitted.map(|(_, frame)| frame)
    }

    /// 最近一次已提交采样槽号（尚无采样时为 `None`）。
    #[must_use]
    pub fn last_submitted_slot(&self) -> Option<usize> {
        self.last_submitted.map(|(slot, _)| slot)
    }

    /// 选择周期回读目标槽：强制刷新优先取最新已提交槽，常规节流优先取前一个已完成槽避免停顿。
    #[must_use]
    pub(crate) fn pick_refresh_slot(&self, prefer_latest: bool) -> Option<(usize, u64)> {
        if prefer_latest {
            self.last_submitted
        } else {
            self.prev_submitted.or(self.last_submitted)
        }
    }

    /// 直接读取指定帧槽的异步镜像缓冲（调用方须先完成该槽 fence 等待）。
    ///
    /// # Errors
    /// 槽号越界、主机读失败或快照长度不符。
    pub fn read_readback_slot(&self, slot: usize) -> Result<ColorScopeSnapshot> {
        if slot >= self.readback_bins.len() {
            return Err(VulkanError::Contract(format!(
                "颜色校验 readback 槽 {slot} 越界（共 {}）",
                self.readback_bins.len()
            )));
        }
        let mut bytes = vec![0u8; COLOR_SCOPE_BINS_BYTES as usize];
        self.readback_bins.slot(slot).read(0, &mut bytes)?;
        ColorScopeSnapshot::from_bytes(&bytes)
    }
}

/// 回读节流 + 最近一次快照（8 Hz 后台测光读，BRP 按需读回）。
#[derive(Resource)]
pub struct ColorScopeReader {
    interval: std::time::Duration,
    last_read: Option<std::time::Instant>,
    snapshot: Option<ColorScopeSnapshot>,
    last_error: Option<String>,
}

impl Default for ColorScopeReader {
    fn default() -> Self {
        Self {
            interval: std::time::Duration::from_millis(125),
            last_read: None,
            snapshot: None,
            last_error: None,
        }
    }
}

impl ColorScopeReader {
    #[must_use]
    pub fn snapshot(&self) -> Option<&ColorScopeSnapshot> {
        self.snapshot.as_ref()
    }

    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// 非阻塞检查最新采样槽是否已完成 GPU 回拷；未完成直接返回 `Ok(false)` 零停顿，完成后拷出快照。
    ///
    /// 供 AutoWB 后台 8 Hz 测光使用，避免刚 `vkQueueSubmit` 后同帧 `wait_slot_fence` 击穿双帧飞行并行度。
    ///
    /// # Errors
    /// fence 状态查询或镜像缓冲读取失败；错误同时记进 [`Self::last_error`]。
    pub fn refresh_if_ready(
        &mut self,
        frames: &FramePool,
        targets: &ColorScopeTargets,
    ) -> Result<bool> {
        let Some((slot, _)) = targets.pick_refresh_slot(true) else {
            return Ok(false);
        };
        // 提交当帧（current_index != slot）若未完成立即让路，保住下一帧录制与提交的双帧并行；
        // 下一帧末（current_index == slot）另一槽已入队喂饱 GPU，且再下一帧 draw_frame 进场必等并重置本槽 fence，
        // 此时兜底等完本槽 fence 后回读，既不断流又消除 GPU 满载下 fence 始终在飞的永久漏读。
        if frames.current_index() != slot {
            if !frames.is_slot_fence_signaled(slot)? {
                return Ok(false);
            }
        } else {
            frames.wait_slot_fence(slot)?;
        }
        self.last_read = Some(std::time::Instant::now());
        match targets.read_readback_slot(slot) {
            Ok(snapshot) => {
                self.snapshot = Some(snapshot);
                self.last_error = None;
                Ok(true)
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
                Err(err)
            }
        }
    }

    /// 到点后等目标槽 fence 完成并读取主机镜像缓冲（`force` 跳过节流）。返回本次是否更新快照。
    ///
    /// # Errors
    /// fence 等待或镜像缓冲读取失败；错误同时记进 [`Self::last_error`]。
    pub fn refresh(
        &mut self,
        frames: &FramePool,
        targets: &ColorScopeTargets,
        force: bool,
    ) -> Result<bool> {
        let Some((slot, _)) = targets.pick_refresh_slot(force) else {
            return Ok(false);
        };
        let now = std::time::Instant::now();
        if !force
            && let Some(last) = self.last_read
            && now.duration_since(last) < self.interval
        {
            return Ok(false);
        }
        self.last_read = Some(now);
        let result = frames
            .wait_slot_fence(slot)
            .and_then(|()| targets.read_readback_slot(slot));
        match result {
            Ok(snapshot) => {
                self.snapshot = Some(snapshot);
                self.last_error = None;
                Ok(true)
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
                Err(err)
            }
        }
    }
}
