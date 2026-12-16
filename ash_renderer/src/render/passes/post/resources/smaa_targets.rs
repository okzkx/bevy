//! SMAA 目标族（LDR / edges / blend ×帧槽 + area/search LUT + SmaaInfo 环）与统一 `LDR_FORMAT`。

use ash::{vk, Device};
use bevy::image::{CompressedImageFormats, Image, ImageType};
use bevy::log::{debug, info};

use crate::common::error::{Result, VulkanError};
use crate::render::core::asset::image_spec::ImageSpec;
use crate::render::core::binding::descriptor_writer::DescriptorWriter;
use crate::render::core::binding::set_layout::{
    merged_pool_sizes, stages, BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use crate::render::core::device::buffer::{BufferRole, FrameRings, GpuBuffer};
use crate::render::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use crate::render::core::device::one_shot_readback::readback_image_region;
use crate::render::core::device::transfer::{StagingImageCopy, UploadBatch, Uploader};
use crate::render::core::target::color::ColorTarget;
use crate::render::resident::assets::gpu_image::GpuImage;

use super::super::config::SMAA_INFO_SIZE;

const SMAA_AREA_LUT_PNG: &[u8] =
    include_bytes!("../../../../../shaders/post/smaa/_smaa_area_lut.png");
const SMAA_SEARCH_LUT_PNG: &[u8] =
    include_bytes!("../../../../../shaders/post/smaa/_smaa_search_lut.png");

const SMAA_BINDING_TEX0: u32 = 0;
const SMAA_BINDING_INFO: u32 = 1;
const SMAA_BINDING_SAMPLER: u32 = 2;
const SMAA_BINDING_TEX1: u32 = 3;
const SMAA_BINDING_TEX2: u32 = 4;

const FS: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;
const VS_FS: vk::ShaderStageFlags = stages(&[vk::ShaderStageFlags::VERTEX, FS]);

/// LDR 后链颜色目标格式（tonemap 写、SMAA 采、ColorScope 采、patch/wire 调试视图写）：
/// 使用 `R8G8B8A8_SRGB` 由硬件在写出时做 sRGB 编码、采样时解码回线性，
/// 消除 8-bit 线性 UNORM 暗部 `0→13→22` 量化断层，同时 `frame_dump` 直接读回真 sRGB 字节。
/// 稳定重导出于 `passes::post::smaa::LDR_FORMAT`。
pub const LDR_FORMAT: vk::Format = vk::Format::R8G8B8A8_SRGB;

/// SMAA 非颜色数据格式（area/search LUT、edges、blend 权重附件须保持线性 UNORM）。
pub(crate) const SMAA_DATA_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;

/// edge/blend 共用：b0 主纹理 / b1 参数 UBO（VS 也读）/ b2 采样器 / b3、b4 两张辅助纹理。
pub(crate) static SMAA_A_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "smaa_a",
    &[
        BindingDesc::new(SMAA_BINDING_TEX0, DescKind::SampledImage, FS),
        BindingDesc::new(SMAA_BINDING_INFO, DescKind::UniformBuffer, VS_FS),
        BindingDesc::new(SMAA_BINDING_SAMPLER, DescKind::Sampler, FS),
        BindingDesc::new(SMAA_BINDING_TEX1, DescKind::SampledImage, FS)
            .array(1, vk::DescriptorBindingFlags::PARTIALLY_BOUND),
        BindingDesc::new(SMAA_BINDING_TEX2, DescKind::SampledImage, FS)
            .array(1, vk::DescriptorBindingFlags::PARTIALLY_BOUND),
    ],
);

/// neighborhood：b0 LDR + b1 参数 UBO + b3 blend 纹理 + b4 线性采样器（复用采样器，已删死绑定 b2）。
pub(crate) static SMAA_B_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "smaa_b",
    &[
        BindingDesc::new(SMAA_BINDING_TEX0, DescKind::SampledImage, FS),
        BindingDesc::new(SMAA_BINDING_INFO, DescKind::UniformBuffer, VS_FS),
        BindingDesc::new(SMAA_BINDING_TEX1, DescKind::SampledImage, FS),
        BindingDesc::new(SMAA_BINDING_TEX2, DescKind::Sampler, FS),
    ],
);

/// SMAA 资源族（由 `PostGpu` 独占）。
pub struct SmaaTargets {
    device: Device,
    set_layout_a: vk::DescriptorSetLayout,
    set_layout_b: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    sets_edge: Vec<vk::DescriptorSet>,
    sets_blend: Vec<vk::DescriptorSet>,
    sets_nb: Vec<vk::DescriptorSet>,
    ldrs: Vec<ColorTarget>,
    edges: Vec<ColorTarget>,
    blends: Vec<ColorTarget>,
    area_lut: GpuImage,
    search_lut: GpuImage,
    infos: FrameRings,
    sampler: vk::Sampler,
    extent: vk::Extent2D,
}

fn decode_lut_png(bytes: &[u8], role: &str) -> Result<(Vec<u8>, u32, u32)> {
    let mut image = Image::from_buffer(
        bytes,
        ImageType::Extension("png"),
        CompressedImageFormats::NONE,
        false,
        bevy::image::ImageSampler::default(),
        bevy::asset::RenderAssetUsages::all(),
    )
    .map_err(|e| VulkanError::Init(format!("{role} LUT PNG 解码失败: {e}")))?;
    let (w, h) = (image.width(), image.height());
    let data = image
        .data
        .take()
        .ok_or_else(|| VulkanError::Init(format!("{role} LUT PNG 数据缺席")))?;
    Ok((data, w, h))
}

fn upload_lut(ctx: &Context, uploader: &mut Uploader, bytes: &[u8], role: &str) -> Result<GpuImage> {
    let sharing = ctx.sharing_families();
    let (data, w, h) = decode_lut_png(bytes, role)?;
    let spec = ImageSpec {
        width: w,
        height: h,
        format: SMAA_DATA_FORMAT,
        mip_levels: 1,
        sampler: bevy::image::ImageSamplerDescriptor::linear(),
    };
    let gpu = GpuImage::create(
        &ctx.device,
        &ctx.instance,
        ctx.physical_device,
        ctx.memory_contract(),
        &spec,
        &sharing,
    )?;
    let ticket = uploader.submit_batch(UploadBatch {
        staging: data,
        image_uploads: vec![StagingImageCopy {
            image: gpu.image(),
            src_offset: 0,
            width: w,
            height: h,
            mip_levels: 1,
            format: spec.format,
        }],
        ..Default::default()
    })?;
    if let Some(ticket) = ticket {
        uploader.wait_until(ticket)?;
    }
    Ok(gpu)
}

impl SmaaTargets {
    /// 建资源链：LUT 直传 → 布局 + 采样器 + pool → 三目标 → UBO → 描述符集。
    ///
    /// # Errors
    /// 附件/LUT/描述符创建失败。
    pub(crate) fn new(
        ctx: &Context,
        uploader: &mut Uploader,
        extent: vk::Extent2D,
    ) -> Result<Self> {
        let area_lut = upload_lut(ctx, uploader, SMAA_AREA_LUT_PNG, "area")?;
        let search_lut = upload_lut(ctx, uploader, SMAA_SEARCH_LUT_PNG, "search")?;
        let sharing = ctx.sharing_families();
        let infos = FrameRings::with_families(
            &ctx.device,
            ctx.memory_contract(),
            u64::from(SMAA_INFO_SIZE),
            BufferRole::FrameUniform,
            &sharing,
        )?;
        let mut this = Self {
            device: ctx.device.clone(),
            set_layout_a: vk::DescriptorSetLayout::null(),
            set_layout_b: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            sets_edge: Vec::new(),
            sets_blend: Vec::new(),
            sets_nb: Vec::new(),
            ldrs: Vec::new(),
            edges: Vec::new(),
            blends: Vec::new(),
            area_lut,
            search_lut,
            infos,
            sampler: vk::Sampler::null(),
            extent,
        };
        this.build_static(ctx)?;
        this.build_targets(ctx, extent)?;
        this.build_descriptors()?;
        info!(
            "SMAA 资源就绪: LDR/edges/blend 三目标 + area 160×560 / search 64×16 LUT 直传 \
             × {} 帧槽 SmaaInfo",
            MAX_FRAMES_IN_FLIGHT,
        );
        Ok(this)
    }

    fn build_targets(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.ldrs.clear();
        self.edges.clear();
        self.blends.clear();
        self.extent = extent;
        for _ in 0..MAX_FRAMES_IN_FLIGHT {
            self.ldrs
                .push(ColorTarget::new(ctx, extent, LDR_FORMAT, false, "smaa ldr")?);
            self.edges.push(ColorTarget::new(
                ctx,
                extent,
                SMAA_DATA_FORMAT,
                false,
                "smaa edges",
            )?);
            self.blends.push(ColorTarget::new(
                ctx,
                extent,
                SMAA_DATA_FORMAT,
                false,
                "smaa blend",
            )?);
        }
        Ok(())
    }

    fn build_static(&mut self, ctx: &Context) -> Result<()> {
        unsafe {
            let device = &self.device;
            self.set_layout_a = SMAA_A_SET_DESC.create(device)?;
            self.set_layout_b = SMAA_B_SET_DESC.create(device)?;
            let slots = MAX_FRAMES_IN_FLIGHT;
            self.sampler = crate::render::core::device::sampler::sampler_key(
                &bevy::image::ImageSamplerDescriptor::linear(),
            )
            .create_sampler(device, ctx.max_sampler_anisotropy())?;
            let pool_sizes = merged_pool_sizes(&[
                (&SMAA_A_SET_DESC, 2 * slots as u32),
                (&SMAA_B_SET_DESC, slots as u32),
            ]);
            self.pool = device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets((3 * slots) as u32)
                    .pool_sizes(&pool_sizes),
                None,
            )?;
            Ok(())
        }
    }

    fn build_descriptors(&mut self) -> Result<()> {
        unsafe {
            let device = &self.device;
            let slots = MAX_FRAMES_IN_FLIGHT;
            let alloc = |layout: vk::DescriptorSetLayout| -> Result<Vec<vk::DescriptorSet>> {
                Ok(device.allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(self.pool)
                        .set_layouts(&std::iter::repeat_n(layout, slots).collect::<Vec<_>>()),
                )?)
            };
            self.sets_edge = alloc(self.set_layout_a)?;
            self.sets_blend = alloc(self.set_layout_a)?;
            self.sets_nb = alloc(self.set_layout_b)?;
            let ro = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
            for slot in 0..slots {
                let info = self.infos.raw(slot);
                let mut edge = DescriptorWriter::new(&SMAA_A_SET_DESC, self.sets_edge[slot]);
                edge.image(SMAA_BINDING_TEX0, self.ldrs[slot].view(), ro)
                    .sampler(SMAA_BINDING_SAMPLER, self.sampler)
                    .buffer(SMAA_BINDING_INFO, info, 0, vk::WHOLE_SIZE);
                edge.submit(device)?;

                let mut blend = DescriptorWriter::new(&SMAA_A_SET_DESC, self.sets_blend[slot]);
                blend
                    .image(SMAA_BINDING_TEX0, self.edges[slot].view(), ro)
                    .sampler(SMAA_BINDING_SAMPLER, self.sampler)
                    .image(SMAA_BINDING_TEX1, self.search_lut.view(), ro)
                    .image(SMAA_BINDING_TEX2, self.area_lut.view(), ro)
                    .buffer(SMAA_BINDING_INFO, info, 0, vk::WHOLE_SIZE);
                blend.submit(device)?;

                let mut nb = DescriptorWriter::new(&SMAA_B_SET_DESC, self.sets_nb[slot]);
                nb.image(SMAA_BINDING_TEX0, self.ldrs[slot].view(), ro)
                    .image(SMAA_BINDING_TEX1, self.blends[slot].view(), ro)
                    .sampler(SMAA_BINDING_TEX2, self.sampler)
                    .buffer(SMAA_BINDING_INFO, info, 0, vk::WHOLE_SIZE);
                nb.submit(device)?;
            }
            Ok(())
        }
    }

    pub(crate) fn rebuild_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        if self.ldr_extent() == extent {
            return Ok(());
        }
        unsafe {
            self.device
                .reset_descriptor_pool(self.pool, vk::DescriptorPoolResetFlags::empty())
        }?;
        self.sets_edge.clear();
        self.sets_blend.clear();
        self.sets_nb.clear();
        self.build_targets(ctx, extent)?;
        self.build_descriptors()?;
        debug!("SMAA 三目标随 swapchain 重建: {extent:?}");
        Ok(())
    }

    pub(crate) fn rebuild(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        if self.ldr_extent() == extent {
            return Ok(());
        }
        unsafe { ctx.device.device_wait_idle() }?;
        self.rebuild_idle(ctx, extent)
    }

    pub fn ldr_extent(&self) -> vk::Extent2D {
        self.extent
    }

    #[must_use]
    pub(crate) fn layout_a(&self) -> SetLayout {
        SetLayout::new(&SMAA_A_SET_DESC, self.set_layout_a)
    }

    #[must_use]
    pub(crate) fn layout_b(&self) -> SetLayout {
        SetLayout::new(&SMAA_B_SET_DESC, self.set_layout_b)
    }

    #[must_use]
    pub(crate) fn set_edge(&self, slot: usize) -> DescSet {
        DescSet::new(&SMAA_A_SET_DESC, self.sets_edge[slot])
    }

    #[must_use]
    pub(crate) fn set_blend(&self, slot: usize) -> DescSet {
        DescSet::new(&SMAA_A_SET_DESC, self.sets_blend[slot])
    }

    #[must_use]
    pub(crate) fn set_nb(&self, slot: usize) -> DescSet {
        DescSet::new(&SMAA_B_SET_DESC, self.sets_nb[slot])
    }

    pub(crate) fn info_mut(&mut self, slot: usize) -> &mut GpuBuffer {
        self.infos.slot_mut(slot)
    }

    #[must_use]
    pub(crate) fn edges_view(&self, slot: usize) -> vk::ImageView {
        self.edges[slot].view()
    }

    #[must_use]
    pub(crate) fn edges_image(&self, slot: usize) -> vk::Image {
        self.edges[slot].image()
    }

    #[must_use]
    pub(crate) fn blend_view(&self, slot: usize) -> vk::ImageView {
        self.blends[slot].view()
    }

    #[must_use]
    pub(crate) fn blend_image(&self, slot: usize) -> vk::Image {
        self.blends[slot].image()
    }

    #[must_use]
    pub fn ldr_view(&self, slot: usize) -> vk::ImageView {
        self.ldrs[slot].view()
    }

    #[must_use]
    pub fn ldr_image(&self, slot: usize) -> vk::Image {
        self.ldrs[slot].image()
    }

    /// 读回 LDR 后链目标（RGBA8，行主序；复用 `readback_image_region`）。
    ///
    /// # Errors
    /// 一次性 staging / 命令池 / 提交 / 映射失败。
    pub fn readback_ldr(&self, ctx: &Context, slot: usize) -> Result<Vec<u8>> {
        readback_image_region(
            ctx,
            self.ldr_image(slot),
            vk::ImageAspectFlags::COLOR,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::Offset2D { x: 0, y: 0 },
            self.extent,
            4,
        )
    }
}

impl Drop for SmaaTargets {
    fn drop(&mut self) {
        unsafe {
            if self.pool != vk::DescriptorPool::null() {
                self.device.destroy_descriptor_pool(self.pool, None);
            }
            if self.set_layout_a != vk::DescriptorSetLayout::null() {
                self.device
                    .destroy_descriptor_set_layout(self.set_layout_a, None);
            }
            if self.set_layout_b != vk::DescriptorSetLayout::null() {
                self.device
                    .destroy_descriptor_set_layout(self.set_layout_b, None);
            }
            if self.sampler != vk::Sampler::null() {
                self.device.destroy_sampler(self.sampler, None);
            }
        }
    }
}
