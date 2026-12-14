//! 1/4 屏幕目标（`scgi_l0` / `scgi_l1` + 几何引导 `scgi_guide`）与**帧槽双缓冲**全分辨率辐照度目标（`scgi_irradiance`）。
//!
//! 全分辨率 `scgi_irradiance` 按 `MAX_FRAMES_IN_FLIGHT = 2` 双缓冲隔离：帧槽 N 的上采样写
//! `irradiance[N]`，合成 pass 在同帧槽读 `irradiance[N]`，与在飞帧 N−1 绝不边写边读；
//! 静态冻结帧通过 `last_written_slot` 读取最后一次有效写入的槽位。

#[path = "targets_io.rs"]
mod targets_io;

use ash::{vk, Device};

use crate::common::error::Result;
use crate::render::core::binding::descriptor_writer::DescriptorWriter;
use crate::render::core::binding::set_layout::{
    BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use crate::render::{Context, MAX_FRAMES_IN_FLIGHT};

use self::targets_io::{create_target, create_view, readback_irradiance_image, ScgiImage};

const CS: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;

pub const SCGI_L0_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
pub const SCGI_L1_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;
pub const SCGI_GUIDE_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
pub const SCGI_BUFFERS: usize = 2;
#[cfg(test)]
pub const SCGI_L0_BYTES: u64 = 8;
#[cfg(test)]
pub const SCGI_L1_BYTES: u64 = 4;
pub const SCGI_IRRADIANCE_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
pub const SCGI_IRRADIANCE_BYTES: u64 = 8;
/// 目标图总数：1/4 双缓冲 ×2 + 1/4 几何引导图 + 全分辨率双帧槽。
pub const SCGI_IMAGES: usize = SCGI_BUFFERS * 2 + 1 + MAX_FRAMES_IN_FLIGHT;

const _: () = assert!(SCGI_IMAGES == 7);

/// 目标集：b0/b1 = 组 A（l0/l1），b2/b3 = 组 B（l0/l1），b4 = 本帧槽全分辨率辐照度，
/// b5 = 1/4 几何引导图（`normal.xyz + depth.w`，供下帧反遮挡种子与时域校验）。
pub(crate) static SCGI_TARGET_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "scgi_targets",
    &[
        BindingDesc::new(0, DescKind::StorageImage, CS),
        BindingDesc::new(1, DescKind::StorageImage, CS),
        BindingDesc::new(2, DescKind::StorageImage, CS),
        BindingDesc::new(3, DescKind::StorageImage, CS),
        BindingDesc::new(4, DescKind::StorageImage, CS),
        BindingDesc::new(5, DescKind::StorageImage, CS),
    ],
);

/// 合成 pass 侧采样集：b0 = 对应帧槽全分辨率辐照度（片元读）。
pub(crate) static SCGI_SAMPLE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "scgi_sample",
    &[BindingDesc::new(
        0,
        DescKind::SampledImage,
        vk::ShaderStageFlags::FRAGMENT,
    )],
);

/// 1/4 屏幕中间目标（双缓冲 + 几何引导）+ 帧槽双缓冲全分辨率辐照度目标 + 常驻描述符集。
#[derive(bevy::prelude::Resource)]
pub struct ScgiTargets {
    device: Device,
    layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    extent: vk::Extent2D,
    full_extent: vk::Extent2D,
    l0: Vec<ScgiImage>,
    l1: Vec<ScgiImage>,
    guide: Option<ScgiImage>,
    /// 全分辨率辐照度（按 `MAX_FRAMES_IN_FLIGHT` 双缓冲隔离）。
    irradiance: Vec<ScgiImage>,
    l0_views: Vec<vk::ImageView>,
    l1_views: Vec<vk::ImageView>,
    guide_view: vk::ImageView,
    irradiance_views: Vec<vk::ImageView>,
    /// 主方向目标集（每帧槽一份，b4 绑对应槽的 `irradiance`）。
    set_main: [vk::DescriptorSet; MAX_FRAMES_IN_FLIGHT],
    /// 反方向目标集（每帧槽一份，b4 绑对应槽的 `irradiance`）。
    set_reverse: [vk::DescriptorSet; MAX_FRAMES_IN_FLIGHT],
    sample_layout: vk::DescriptorSetLayout,
    sample_pool: vk::DescriptorPool,
    /// 合成 pass 采样集（每帧槽一份，b0 绑对应槽的 `irradiance`）。
    sample_sets: [vk::DescriptorSet; MAX_FRAMES_IN_FLIGHT],
    transition_pool: vk::CommandPool,
    /// 最近一次已提交写入全分辨率辐照度的帧槽；resize 或清空时重置为 `None`。
    last_written_slot: Option<usize>,
}

impl ScgiTargets {
    pub fn new(ctx: &Context) -> Result<Self> {
        let device = &ctx.device;
        let mut this = Self {
            device: device.clone(),
            layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            extent: vk::Extent2D::default(),
            full_extent: vk::Extent2D::default(),
            l0: Vec::new(),
            l1: Vec::new(),
            guide: None,
            irradiance: Vec::new(),
            l0_views: Vec::new(),
            l1_views: Vec::new(),
            guide_view: vk::ImageView::null(),
            irradiance_views: Vec::new(),
            set_main: [vk::DescriptorSet::null(); MAX_FRAMES_IN_FLIGHT],
            set_reverse: [vk::DescriptorSet::null(); MAX_FRAMES_IN_FLIGHT],
            sample_layout: vk::DescriptorSetLayout::null(),
            sample_pool: vk::DescriptorPool::null(),
            sample_sets: [vk::DescriptorSet::null(); MAX_FRAMES_IN_FLIGHT],
            transition_pool: vk::CommandPool::null(),
            last_written_slot: None,
        };
        let target_set_count = (2 * MAX_FRAMES_IN_FLIGHT) as u32;
        this.layout = SCGI_TARGET_SET_DESC.create(device)?;
        let pool_sizes = SCGI_TARGET_SET_DESC.pool_sizes_vec(target_set_count);
        this.pool = unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(target_set_count)
                    .pool_sizes(&pool_sizes),
                None,
            )?
        };
        let layouts = vec![this.layout; target_set_count as usize];
        let sets = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(this.pool)
                    .set_layouts(&layouts),
            )?
        };
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            this.set_main[slot] = sets[slot * 2];
            this.set_reverse[slot] = sets[slot * 2 + 1];
        }
        let sample_count = MAX_FRAMES_IN_FLIGHT as u32;
        this.sample_layout = SCGI_SAMPLE_SET_DESC.create(device)?;
        let sample_pool_sizes = SCGI_SAMPLE_SET_DESC.pool_sizes_vec(sample_count);
        this.sample_pool = unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(sample_count)
                    .pool_sizes(&sample_pool_sizes),
                None,
            )?
        };
        let sample_layouts = vec![this.sample_layout; MAX_FRAMES_IN_FLIGHT];
        let sample_sets = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(this.sample_pool)
                    .set_layouts(&sample_layouts),
            )?
        };
        this.sample_sets.copy_from_slice(&sample_sets);
        Ok(this)
    }

    /// 尺寸变化时重建目标图并重写各帧槽描述符集；同尺寸空操作。
    pub fn ensure(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        if target_extents_match(self.extent, self.full_extent, extent) && !self.l0.is_empty() {
            return Ok(());
        }
        let device = &ctx.device;
        let low = low_extent(extent);
        let full = nonzero_extent(extent);
        if self.transition_pool != vk::CommandPool::null() {
            unsafe { device.queue_wait_idle(ctx.queue)? };
            self.drop_transition_pool();
        }
        self.drop_targets();
        for _ in 0..SCGI_BUFFERS {
            self.l0.push(create_target(ctx, low, SCGI_L0_FORMAT)?);
            self.l1.push(create_target(ctx, low, SCGI_L1_FORMAT)?);
        }
        let guide = create_target(ctx, low, SCGI_GUIDE_FORMAT)?;
        let guide_view = create_view(device, guide.image, SCGI_GUIDE_FORMAT)?;
        self.guide = Some(guide);
        self.guide_view = guide_view;
        for _ in 0..MAX_FRAMES_IN_FLIGHT {
            self.irradiance
                .push(create_target(ctx, full, SCGI_IRRADIANCE_FORMAT)?);
        }
        for img in &self.l0 {
            self.l0_views
                .push(create_view(device, img.image, SCGI_L0_FORMAT)?);
        }
        for img in &self.l1 {
            self.l1_views
                .push(create_view(device, img.image, SCGI_L1_FORMAT)?);
        }
        for img in &self.irradiance {
            self.irradiance_views
                .push(create_view(device, img.image, SCGI_IRRADIANCE_FORMAT)?);
        }
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            let irr_view = self.irradiance_views[slot];
            for (set, forward) in [(self.set_main[slot], true), (self.set_reverse[slot], false)] {
                let (a0, a1, b0, b1) = if forward {
                    (
                        self.l0_views[0],
                        self.l1_views[0],
                        self.l0_views[1],
                        self.l1_views[1],
                    )
                } else {
                    (
                        self.l0_views[1],
                        self.l1_views[1],
                        self.l0_views[0],
                        self.l1_views[0],
                    )
                };
                let mut writer = DescriptorWriter::new(&SCGI_TARGET_SET_DESC, set);
                writer
                    .image(0, a0, vk::ImageLayout::GENERAL)
                    .image(1, a1, vk::ImageLayout::GENERAL)
                    .image(2, b0, vk::ImageLayout::GENERAL)
                    .image(3, b1, vk::ImageLayout::GENERAL)
                    .image(4, irr_view, vk::ImageLayout::GENERAL)
                    .image(5, self.guide_view, vk::ImageLayout::GENERAL);
                writer.submit(device)?;
            }
            let mut sample_writer =
                DescriptorWriter::new(&SCGI_SAMPLE_SET_DESC, self.sample_sets[slot]);
            sample_writer.image(0, irr_view, vk::ImageLayout::GENERAL);
            sample_writer.submit(device)?;
        }
        self.transition_all(ctx)?;
        self.extent = low;
        self.full_extent = full;
        Ok(())
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        SetLayout::new(&SCGI_TARGET_SET_DESC, self.layout)
    }

    #[must_use]
    pub fn set(&self, slot: usize) -> DescSet {
        DescSet::new(&SCGI_TARGET_SET_DESC, self.set_main[slot])
    }

    #[must_use]
    pub fn set_reverse(&self, slot: usize) -> DescSet {
        DescSet::new(&SCGI_TARGET_SET_DESC, self.set_reverse[slot])
    }

    #[must_use]
    pub fn sample_layout(&self) -> SetLayout {
        SetLayout::new(&SCGI_SAMPLE_SET_DESC, self.sample_layout)
    }

    /// 合成 pass 与调试视图消费的全分辨率辐照度采样集：
    /// 正常帧读本槽 `slot`；静态冻结帧读最近一次有效写入的槽位 `last_written_slot`。
    #[must_use]
    pub fn sample_set(&self, slot: usize, frozen: bool) -> DescSet {
        let idx = if frozen {
            self.last_written_slot.unwrap_or(slot)
        } else {
            slot
        };
        DescSet::new(&SCGI_SAMPLE_SET_DESC, self.sample_sets[idx])
    }

    pub fn full_extent(&self) -> vk::Extent2D {
        self.full_extent
    }

    pub fn low_extent(&self) -> vk::Extent2D {
        self.extent
    }

    #[must_use]
    pub fn initialized(&self) -> bool {
        self.last_written_slot.is_some()
    }

    /// 提交成功后记录本帧写入的槽位。
    pub fn mark_written(&mut self, slot: usize) {
        self.last_written_slot = Some(slot);
    }

    /// GI 关闭或表重建后重置历史标志，防止首帧沿用过时辐照度图进入冻结。
    pub fn reset_history(&mut self) {
        self.last_written_slot = None;
    }

    #[must_use]
    pub fn irradiance_image(&self) -> vk::Image {
        self.irradiance[self.last_written_slot.unwrap_or(0)].image
    }

    #[must_use]
    pub fn irradiance_image_for(&self, slot: usize) -> vk::Image {
        self.irradiance[slot].image
    }

    #[must_use]
    pub fn low_l0_image(&self, index: usize) -> vk::Image {
        self.l0[index].image
    }

    #[must_use]
    pub fn low_l1_image(&self, index: usize) -> vk::Image {
        self.l1[index].image
    }

    /// 读回最近有效槽的 `scgi_irradiance`（RGBA16F，读完迁回 GENERAL）。
    pub fn readback_irradiance(&self, ctx: &Context) -> Result<Vec<u8>> {
        readback_irradiance_image(
            ctx,
            self.irradiance_image(),
            self.full_extent,
            SCGI_IRRADIANCE_BYTES,
        )
    }

    fn transition_all(&mut self, ctx: &Context) -> Result<()> {
        let mut images: Vec<vk::Image> = self.l0.iter().map(|i| i.image).collect();
        images.extend(self.l1.iter().map(|i| i.image));
        if let Some(guide) = &self.guide {
            images.push(guide.image);
        }
        images.extend(self.irradiance.iter().map(|i| i.image));
        if images.is_empty() {
            return Ok(());
        }
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        let barriers: Vec<vk::ImageMemoryBarrier> = images
            .iter()
            .map(|image| {
                vk::ImageMemoryBarrier::default()
                    .old_layout(vk::ImageLayout::UNDEFINED)
                    .new_layout(vk::ImageLayout::GENERAL)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(*image)
                    .subresource_range(range)
                    .src_access_mask(vk::AccessFlags::empty())
                    .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE)
            })
            .collect();
        let device = &ctx.device;
        self.transition_pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(ctx.queue_family_index)
                    .flags(vk::CommandPoolCreateFlags::TRANSIENT),
                None,
            )?
        };
        let pool = self.transition_pool;
        let mut submitted = false;
        let result = unsafe {
            (|| -> Result<()> {
                let cb = device.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )?[0];
                device.begin_command_buffer(
                    cb,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )?;
                device.cmd_pipeline_barrier(
                    cb,
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &barriers,
                );
                device.end_command_buffer(cb)?;
                device.queue_submit(
                    ctx.queue,
                    &[vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cb))],
                    vk::Fence::null(),
                )?;
                submitted = true;
                device.queue_wait_idle(ctx.queue)?;
                Ok(())
            })()
        };
        if transition_pool_can_drop(submitted, result.is_ok()) {
            self.drop_transition_pool();
        }
        result
    }

    fn drop_transition_pool(&mut self) {
        if self.transition_pool != vk::CommandPool::null() {
            unsafe { self.device.destroy_command_pool(self.transition_pool, None) };
            self.transition_pool = vk::CommandPool::null();
        }
    }

    fn drop_targets(&mut self) {
        for view in self
            .l0_views
            .drain(..)
            .chain(self.l1_views.drain(..))
            .chain(self.irradiance_views.drain(..))
        {
            unsafe { self.device.destroy_image_view(view, None) };
        }
        if self.guide_view != vk::ImageView::null() {
            unsafe { self.device.destroy_image_view(self.guide_view, None) };
            self.guide_view = vk::ImageView::null();
        }
        self.l0.clear();
        self.l1.clear();
        self.guide = None;
        self.irradiance.clear();
        self.extent = vk::Extent2D::default();
        self.full_extent = vk::Extent2D::default();
        self.last_written_slot = None;
    }
}

impl Drop for ScgiTargets {
    fn drop(&mut self) {
        self.drop_transition_pool();
        self.drop_targets();
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device.destroy_descriptor_set_layout(self.layout, None);
            self.device.destroy_descriptor_pool(self.sample_pool, None);
            self.device
                .destroy_descriptor_set_layout(self.sample_layout, None);
        }
    }
}

fn transition_pool_can_drop(submitted: bool, completed: bool) -> bool {
    !submitted || completed
}

fn nonzero_extent(extent: vk::Extent2D) -> vk::Extent2D {
    vk::Extent2D {
        width: extent.width.max(1),
        height: extent.height.max(1),
    }
}

fn target_extents_match(
    current_low: vk::Extent2D,
    current_full: vk::Extent2D,
    requested: vk::Extent2D,
) -> bool {
    current_low == low_extent(requested) && current_full == nonzero_extent(requested)
}

/// 1/4 尺寸 = 全分辨率向上取整除以 4（下限 1）。
pub fn low_extent(extent: vk::Extent2D) -> vk::Extent2D {
    vk::Extent2D {
        width: extent.width.max(1).div_ceil(4),
        height: extent.height.max(1).div_ceil(4),
    }
}

#[cfg(test)]
#[path = "targets_tests.rs"]
mod tests;
