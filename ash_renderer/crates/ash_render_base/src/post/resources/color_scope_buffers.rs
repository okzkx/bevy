//! 颜色校验 GPU bins 缓冲资源族与 8 Hz 节流回读器（`ColorScopeReader`）。

use ash::{vk, Device};
use bevy::prelude::Resource;

use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::binding::descriptor_pool::allocate_descriptor_sets_with_pool;
use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
use ash_render_core::core::binding::set_layout::{
    BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use ash_render_core::core::device::buffer::{BufferHandle, BufferRole, FrameRings, GpuBuffer};
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use ash_render_core::core::device::one_shot_readback::OneShotReadback;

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

/// 采样资源族：每帧槽一份 `DeviceStorage` bins + 一张描述符集（由 `PostGpu` 独占）。
pub struct ColorScopeTargets {
    device: Device,
    layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    bins: FrameRings,
    sets: Vec<vk::DescriptorSet>,
    bound: Vec<[vk::ImageView; 3]>,
    frame_index: u64,
    last_slot: usize,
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
    /// 建 `DeviceStorage` bins 环与描述符布局/池/集（复用统一描述符池分配助手）。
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
            sets,
            bound: vec![[vk::ImageView::null(); 3]; slots],
            frame_index: 0,
            last_slot: 0,
        })
    }

    pub(crate) fn begin_frame(&mut self, slot: usize) -> Result<u64> {
        if slot >= self.bins.len() {
            return Err(VulkanError::Contract(format!(
                "颜色校验 bins 槽 {slot} 越界（共 {}）",
                self.bins.len()
            )));
        }
        let frame_index = self.frame_index;
        self.frame_index = self.frame_index.wrapping_add(1);
        self.last_slot = slot;
        Ok(frame_index)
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
    pub(crate) fn layout(&self) -> SetLayout {
        SetLayout::new(&COLOR_SCOPE_SET_DESC, self.layout)
    }

    #[must_use]
    pub fn frame_index(&self) -> u64 {
        self.frame_index
    }

    #[must_use]
    pub fn last_slot(&self) -> usize {
        self.last_slot
    }

    /// 回读某帧槽的 bins（one-shot 拷贝 + fence）。
    ///
    /// # Errors
    /// 槽号越界、一次性 staging/提交/映射失败或读到的总长不符。
    pub fn read_bins(&self, ctx: &Context, slot: usize) -> Result<ColorScopeSnapshot> {
        if slot >= self.bins.len() {
            return Err(VulkanError::Contract(format!(
                "颜色校验 bins 槽 {slot} 越界（共 {}）",
                self.bins.len()
            )));
        }
        let mut bytes = vec![0u8; COLOR_SCOPE_BINS_BYTES as usize];
        unsafe {
            let readback = OneShotReadback::begin(ctx, COLOR_SCOPE_BINS_BYTES)?;
            let region = vk::BufferCopy::default()
                .src_offset(0)
                .dst_offset(0)
                .size(COLOR_SCOPE_BINS_BYTES);
            ctx.device.cmd_copy_buffer(
                readback.cb,
                self.bins.raw(slot).raw(),
                readback.staging,
                std::slice::from_ref(&region),
            );
            readback.finish_and_read(ctx, &mut bytes)?;
        }
        ColorScopeSnapshot::from_bytes(&bytes)
    }
}

/// 回读节流 + 最近一次快照（egui「颜色」页 8 Hz 读，BRP 手动触发）。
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

    /// 到点才回读（`force` 跳过节流）。返回本次是否真的读了。
    ///
    /// # Errors
    /// bins 拷贝/映射失败；错误同时记进 [`Self::last_error`]。
    pub fn refresh(
        &mut self,
        ctx: &Context,
        targets: &ColorScopeTargets,
        slot: usize,
        force: bool,
    ) -> Result<bool> {
        let now = std::time::Instant::now();
        if !force
            && let Some(last) = self.last_read
            && now.duration_since(last) < self.interval
        {
            return Ok(false);
        }
        self.last_read = Some(now);
        match targets.read_bins(ctx, slot) {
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
