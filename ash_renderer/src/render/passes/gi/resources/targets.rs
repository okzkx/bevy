//! 1/4 屏幕目标（全彩 3×`RGBA8` L1 + L0 + 双帧 FP32/FP16 几何引导 + 独立持久时域历史）
//! 与帧槽双缓冲全分辨率辐照度目标（`scgi_irradiance`）。
//!
//! 静态预烘焙 16 组描述符集（`2 帧槽 × 2 帧奇偶 × 4 路由`），零运行期描述符写：
//! - 4 组 1/4 L0+L1x/y/z 缓冲：`hist[0]`, `hist[1]`（独立时域历史，永不被空间去噪污染）+
//!   `tmp0`, `tmp1`（查表/去噪 ping-pong）；
//! - 2 组 1/4 几何引导：`guide_pos[2]`（`RGBA32F`：`world_pos.xyz + depth.w`）与
//!   `guide_norm[2]`（`RGBA16F`：`normal.xyz + guide_phase.w`）；
//! - 2 组全分辨率 `irradiance[MAX_FRAMES_IN_FLIGHT]`（`RGBA16F`）。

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
pub const SCGI_GUIDE_POS_FORMAT: vk::Format = vk::Format::R32G32B32A32_SFLOAT;
pub const SCGI_GUIDE_NORM_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
pub const SCGI_IRRADIANCE_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
pub const SCGI_IRRADIANCE_BYTES: u64 = 8;

/// 4 组 1/4 辐照度包下标：0/1 = 帧奇偶持久历史 `hist[0/1]`，2/3 = 临时工作 `tmp0/tmp1`。
const BUNDLE_COUNT: usize = 4;
const BUNDLE_TMP0: usize = 2;
const BUNDLE_TMP1: usize = 3;
const PARITIES: usize = 2;
const ROUTE_COUNT: usize = 4;

/// 单帧内屏幕链的 4 条静态无别名路由（`in` 与 `out` 与 `hist_prev` 恒互异）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScgiRoute {
    /// `in = tmp1`, `out = tmp0`（`screen_guide` / `screen_gather` / 奇数次 `denoise` / 终值在 `tmp1` 时的 `upsample`）。
    Tmp1ToTmp0 = 0,
    /// `in = tmp0`, `out = hist[curr]`（`screen_temporal` 与读 `hist[prev]`/`prev_guide` 的 `patch_alloc`）。
    Tmp0ToHist = 1,
    /// `in = hist[curr]`, `out = tmp1`（第 0 遍 `denoise` 与 `denoise_passes == 0` 时的 `upsample`）。
    HistToTmp1 = 2,
    /// `in = tmp0`, `out = tmp1`（偶数次 `denoise` `k >= 2` 与终值在 `tmp0` 时的 `upsample`）。
    Tmp0ToTmp1 = 3,
}

/// 1/4 屏幕目标集（17 个绑定）：
/// - `b0..b3`: `in_{l0,l1x,l1y,l1z}`（`SampledImage`，只读）
/// - `b4..b7`: `out_{l0,l1x,l1y,l1z}`（`StorageImage`，只写）
/// - `b8..b11`: `hist_{l0,l1x,l1y,l1z}`（`SampledImage`，上一帧持久历史）
/// - `b12..b13`: `guide_{pos,norm}`（`StorageImage`，本帧引导写/读）
/// - `b14..b15`: `prev_guide_{pos,norm}`（`SampledImage`，上一帧引导只读）
/// - `b16`: `scgi_irradiance_out`（`StorageImage`，本帧槽全分辨率辐照度）
pub(crate) static SCGI_TARGET_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "scgi_targets",
    &[
        BindingDesc::new(0, DescKind::SampledImage, CS),
        BindingDesc::new(1, DescKind::SampledImage, CS),
        BindingDesc::new(2, DescKind::SampledImage, CS),
        BindingDesc::new(3, DescKind::SampledImage, CS),
        BindingDesc::new(4, DescKind::StorageImage, CS),
        BindingDesc::new(5, DescKind::StorageImage, CS),
        BindingDesc::new(6, DescKind::StorageImage, CS),
        BindingDesc::new(7, DescKind::StorageImage, CS),
        BindingDesc::new(8, DescKind::SampledImage, CS),
        BindingDesc::new(9, DescKind::SampledImage, CS),
        BindingDesc::new(10, DescKind::SampledImage, CS),
        BindingDesc::new(11, DescKind::SampledImage, CS),
        BindingDesc::new(12, DescKind::StorageImage, CS),
        BindingDesc::new(13, DescKind::StorageImage, CS),
        BindingDesc::new(14, DescKind::SampledImage, CS),
        BindingDesc::new(15, DescKind::SampledImage, CS),
        BindingDesc::new(16, DescKind::StorageImage, CS),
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

struct LowBundle {
    l0: ScgiImage,
    l1x: ScgiImage,
    l1y: ScgiImage,
    l1z: ScgiImage,
    l0_view: vk::ImageView,
    l1x_view: vk::ImageView,
    l1y_view: vk::ImageView,
    l1z_view: vk::ImageView,
}

impl LowBundle {
    fn create(ctx: &Context, low: vk::Extent2D) -> Result<Self> {
        let device = &ctx.device;
        let l0 = create_target(ctx, low, SCGI_L0_FORMAT)?;
        let l1x = create_target(ctx, low, SCGI_L1_FORMAT)?;
        let l1y = create_target(ctx, low, SCGI_L1_FORMAT)?;
        let l1z = create_target(ctx, low, SCGI_L1_FORMAT)?;
        let l0_view = create_view(device, l0.image, SCGI_L0_FORMAT)?;
        let l1x_view = create_view(device, l1x.image, SCGI_L1_FORMAT)?;
        let l1y_view = create_view(device, l1y.image, SCGI_L1_FORMAT)?;
        let l1z_view = create_view(device, l1z.image, SCGI_L1_FORMAT)?;
        Ok(Self {
            l0,
            l1x,
            l1y,
            l1z,
            l0_view,
            l1x_view,
            l1y_view,
            l1z_view,
        })
    }

    fn destroy_views(&self, device: &Device) {
        unsafe {
            device.destroy_image_view(self.l0_view, None);
            device.destroy_image_view(self.l1x_view, None);
            device.destroy_image_view(self.l1y_view, None);
            device.destroy_image_view(self.l1z_view, None);
        }
    }

    fn push_images(&self, out: &mut Vec<vk::Image>) {
        out.extend([
            self.l0.image,
            self.l1x.image,
            self.l1y.image,
            self.l1z.image,
        ]);
    }
}

struct GuideBundle {
    pos: ScgiImage,
    norm: ScgiImage,
    pos_view: vk::ImageView,
    norm_view: vk::ImageView,
}

impl GuideBundle {
    fn create(ctx: &Context, low: vk::Extent2D) -> Result<Self> {
        let device = &ctx.device;
        let pos = create_target(ctx, low, SCGI_GUIDE_POS_FORMAT)?;
        let norm = create_target(ctx, low, SCGI_GUIDE_NORM_FORMAT)?;
        let pos_view = create_view(device, pos.image, SCGI_GUIDE_POS_FORMAT)?;
        let norm_view = create_view(device, norm.image, SCGI_GUIDE_NORM_FORMAT)?;
        Ok(Self {
            pos,
            norm,
            pos_view,
            norm_view,
        })
    }

    fn destroy_views(&self, device: &Device) {
        unsafe {
            device.destroy_image_view(self.pos_view, None);
            device.destroy_image_view(self.norm_view, None);
        }
    }

    fn push_images(&self, out: &mut Vec<vk::Image>) {
        out.extend([self.pos.image, self.norm.image]);
    }
}

/// 1/4 全彩屏幕中间目标 + 双帧几何引导 + 帧槽双缓冲全分辨率辐照度目标 + 静态路由集。
#[derive(bevy::prelude::Resource)]
pub struct ScgiTargets {
    device: Device,
    layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    extent: vk::Extent2D,
    full_extent: vk::Extent2D,
    bundles: Vec<LowBundle>,
    guides: Vec<GuideBundle>,
    irradiance: Vec<ScgiImage>,
    irradiance_views: Vec<vk::ImageView>,
    /// 静态预烘焙集：`sets[slot][parity][route]`。
    sets: [[[vk::DescriptorSet; ROUTE_COUNT]; PARITIES]; MAX_FRAMES_IN_FLIGHT],
    sample_layout: vk::DescriptorSetLayout,
    sample_pool: vk::DescriptorPool,
    sample_sets: [vk::DescriptorSet; MAX_FRAMES_IN_FLIGHT],
    transition_pool: vk::CommandPool,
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
            bundles: Vec::new(),
            guides: Vec::new(),
            irradiance: Vec::new(),
            irradiance_views: Vec::new(),
            sets: [[[vk::DescriptorSet::null(); ROUTE_COUNT]; PARITIES]; MAX_FRAMES_IN_FLIGHT],
            sample_layout: vk::DescriptorSetLayout::null(),
            sample_pool: vk::DescriptorPool::null(),
            sample_sets: [vk::DescriptorSet::null(); MAX_FRAMES_IN_FLIGHT],
            transition_pool: vk::CommandPool::null(),
            last_written_slot: None,
        };
        let target_set_count = (MAX_FRAMES_IN_FLIGHT * PARITIES * ROUTE_COUNT) as u32;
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
        let allocated = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(this.pool)
                    .set_layouts(&layouts),
            )?
        };
        let mut cursor = 0;
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            for parity in 0..PARITIES {
                for route in 0..ROUTE_COUNT {
                    this.sets[slot][parity][route] = allocated[cursor];
                    cursor += 1;
                }
            }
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

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下重建目标图并重写静态路由集；同尺寸空操作。
    pub fn ensure_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        if target_extents_match(self.extent, self.full_extent, extent) && !self.bundles.is_empty() {
            return Ok(());
        }
        if self.transition_pool != vk::CommandPool::null() {
            self.drop_transition_pool();
        }
        self.rebuild_targets_inner(ctx, extent)
    }

    /// 尺寸变化时重建目标图并重写全部静态路由集；同尺寸空操作。
    pub fn ensure(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        if target_extents_match(self.extent, self.full_extent, extent) && !self.bundles.is_empty() {
            return Ok(());
        }
        if !self.bundles.is_empty() {
            unsafe { ctx.device.device_wait_idle() }?;
        }
        if self.transition_pool != vk::CommandPool::null() {
            self.drop_transition_pool();
        }
        self.rebuild_targets_inner(ctx, extent)
    }

    fn rebuild_targets_inner(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        let device = &ctx.device;
        let low = low_extent(extent);
        let full = nonzero_extent(extent);
        self.drop_targets();
        for _ in 0..BUNDLE_COUNT {
            self.bundles.push(LowBundle::create(ctx, low)?);
        }
        for _ in 0..PARITIES {
            self.guides.push(GuideBundle::create(ctx, low)?);
        }
        for _ in 0..MAX_FRAMES_IN_FLIGHT {
            let img = create_target(ctx, full, SCGI_IRRADIANCE_FORMAT)?;
            let view = create_view(device, img.image, SCGI_IRRADIANCE_FORMAT)?;
            self.irradiance.push(img);
            self.irradiance_views.push(view);
        }
        let general = vk::ImageLayout::GENERAL;
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            let irr_view = self.irradiance_views[slot];
            for parity in 0..PARITIES {
                let curr = parity;
                let prev = 1 - parity;
                let routes: [(usize, usize); ROUTE_COUNT] = [
                    (BUNDLE_TMP1, BUNDLE_TMP0),
                    (BUNDLE_TMP0, curr),
                    (curr, BUNDLE_TMP1),
                    (BUNDLE_TMP0, BUNDLE_TMP1),
                ];
                let hist = &self.bundles[prev];
                let g_curr = &self.guides[curr];
                let g_prev = &self.guides[prev];
                for (r_idx, (in_idx, out_idx)) in routes.into_iter().enumerate() {
                    let inp = &self.bundles[in_idx];
                    let out = &self.bundles[out_idx];
                    let mut w =
                        DescriptorWriter::new(&SCGI_TARGET_SET_DESC, self.sets[slot][parity][r_idx]);
                    w.image(0, inp.l0_view, general)
                        .image(1, inp.l1x_view, general)
                        .image(2, inp.l1y_view, general)
                        .image(3, inp.l1z_view, general)
                        .image(4, out.l0_view, general)
                        .image(5, out.l1x_view, general)
                        .image(6, out.l1y_view, general)
                        .image(7, out.l1z_view, general)
                        .image(8, hist.l0_view, general)
                        .image(9, hist.l1x_view, general)
                        .image(10, hist.l1y_view, general)
                        .image(11, hist.l1z_view, general)
                        .image(12, g_curr.pos_view, general)
                        .image(13, g_curr.norm_view, general)
                        .image(14, g_prev.pos_view, general)
                        .image(15, g_prev.norm_view, general)
                        .image(16, irr_view, general);
                    w.submit(device)?;
                }
            }
            let mut sample_writer =
                DescriptorWriter::new(&SCGI_SAMPLE_SET_DESC, self.sample_sets[slot]);
            sample_writer.image(0, irr_view, general);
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
    pub fn route_set(&self, slot: usize, frame_index: u32, route: ScgiRoute) -> DescSet {
        let parity = (frame_index & 1) as usize;
        DescSet::new(&SCGI_TARGET_SET_DESC, self.sets[slot][parity][route as usize])
    }

    #[must_use]
    pub fn sample_layout(&self) -> SetLayout {
        SetLayout::new(&SCGI_SAMPLE_SET_DESC, self.sample_layout)
    }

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

    pub fn mark_written(&mut self, slot: usize) {
        self.last_written_slot = Some(slot);
    }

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
        self.bundles[index % PARITIES].l0.image
    }

    #[must_use]
    pub fn low_l1_images(&self, index: usize) -> [vk::Image; 3] {
        let b = &self.bundles[index % PARITIES];
        [b.l1x.image, b.l1y.image, b.l1z.image]
    }

    pub fn readback_irradiance(&self, ctx: &Context) -> Result<Vec<u8>> {
        readback_irradiance_image(
            ctx,
            self.irradiance_image(),
            self.full_extent,
            SCGI_IRRADIANCE_BYTES,
        )
    }

    fn transition_all(&mut self, ctx: &Context) -> Result<()> {
        let mut images = Vec::new();
        for b in &self.bundles {
            b.push_images(&mut images);
        }
        for g in &self.guides {
            g.push_images(&mut images);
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
        for b in &self.bundles {
            b.destroy_views(&self.device);
        }
        for g in &self.guides {
            g.destroy_views(&self.device);
        }
        for view in self.irradiance_views.drain(..) {
            unsafe { self.device.destroy_image_view(view, None) };
        }
        self.bundles.clear();
        self.guides.clear();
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
