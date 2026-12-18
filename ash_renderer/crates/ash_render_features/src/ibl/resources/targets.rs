//! IBL 进程级 GPU 目标资源：环境 cubemap、DFG LUT、采样器与 SH/stats/GlobalProbe 缓冲。
//!
//! 全部句柄由 RAII 子结构持有，字段声明顺序直接决定析构顺序（视图先于图像），
//! 构造中途任一 `?` 失败零句柄泄漏。

use ash::{vk, Device};
use bevy::log::info;

use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::device::buffer::{
    create_bound_image_memory, BufferHandle, BufferRole, GpuBuffer,
};
use ash_render_core::core::device::context::Context;

/// 环境 cubemap 边长（像素）。
pub(crate) const IBL_CUBE_SIZE: u32 = 256;
/// 环境 cubemap 级数：256 → 1 的全链；`mip 0` 是锐利源，1..8 是预滤波结果。
pub const IBL_CUBE_MIPS: u32 = 9;
/// 环境与 DFG LUT 共用的格式（RGBA16F）：一张能力查询覆盖两者。
const IBL_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
/// 环境 cubemap 的层数（六面）。
pub(crate) const CUBE_LAYERS: u32 = 6;
/// 采样时节选预滤波 mip 的上界 = 级数 − 1。
pub(crate) const IBL_MAX_MIP: f32 = (IBL_CUBE_MIPS - 1) as f32;

/// DFG LUT 边长（像素；x = NoV、y = perceptualRoughness）。
pub(crate) const DFG_LUT_SIZE: u32 = 128;

/// SH 投影方向数（1024 起；样本太少 Y22 等高阶项会抖）。
const SH_SAMPLES: u32 = 1024;
/// SH 投影的线程数 = partial 表行数（sh_reduce 按同值归约）。
const SH_THREADS: u32 = 256;
/// 每条 partial 行的浮点数（9 系数 × RGB）。
const SH_ROW_FLOATS: usize = 27;
pub(crate) const PARTIAL_BUFFER_SIZE: u64 = SH_THREADS as u64 * SH_ROW_FLOATS as u64 * 4;
pub(crate) const RADIANCE_BUFFER_SIZE: u64 = SH_SAMPLES as u64 * 16;
/// SH 缓冲：9 行 vec4（xyz = RGB，w = 0）。
pub const IBL_SH_BUFFER_SIZE: u64 = 9 * 16;
/// 自检 stats：`[0]` = l=0 相对误差、`[1..15]` = 14 个法线的相对误差；末位留对齐。
pub const IBL_STATS_FLOATS: usize = 16;
pub const IBL_STATS_BUFFER_SIZE: u64 = IBL_STATS_FLOATS as u64 * 4;

/// GlobalProbe 桶网格边长：4×4 = 16 桶（与 shader 的 `BUCKET_RESOLUTION` 同值）。
pub const IBL_PROBE_RESOLUTION: u32 = 4;
/// GlobalProbe 桶数（= resolution²）。
pub const IBL_PROBE_BUCKETS: u32 = IBL_PROBE_RESOLUTION * IBL_PROBE_RESOLUTION;
/// 桶缓冲：每桶 4 个 vec4（l0 / l1x / l1y / l1z，w 未用）= 16×64B = 1KB。
pub const IBL_PROBE_BUFFER_SIZE: u64 = IBL_PROBE_BUCKETS as u64 * 4 * 16;

/// 一张 image + 它的 dedicated memory（恰量分配、偏移 0 绑定）。
struct IblImage {
    device: Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
}

impl Drop for IblImage {
    fn drop(&mut self) {
        // 不等 GPU：退出排空在 teardown_vulkan（先于本结构 Drop）
        unsafe {
            self.device.destroy_image(self.image, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

/// 独占 `vk::ImageView` RAII 包装。
struct OwnedImageView {
    device: Device,
    raw: vk::ImageView,
}

impl OwnedImageView {
    /// # Safety
    /// `image` 须为合法的 `vk::Image` 句柄，且存活期覆盖本视图销毁。
    unsafe fn create(
        device: &Device,
        image: vk::Image,
        view_type: vk::ImageViewType,
        range: vk::ImageSubresourceRange,
    ) -> Result<Self> {
        let info = vk::ImageViewCreateInfo::default()
            .image(image)
            .view_type(view_type)
            .format(IBL_FORMAT)
            .subresource_range(range);
        let raw = unsafe { device.create_image_view(&info, None) }?;
        Ok(Self {
            device: device.clone(),
            raw,
        })
    }

    fn raw(&self) -> vk::ImageView {
        self.raw
    }
}

impl Drop for OwnedImageView {
    fn drop(&mut self) {
        unsafe { self.device.destroy_image_view(self.raw, None) };
    }
}

/// 独占 `vk::Sampler` RAII 包装。
struct OwnedSampler {
    device: Device,
    raw: vk::Sampler,
}

impl OwnedSampler {
    fn create_linear_clamp(device: &Device) -> Result<Self> {
        let raw = unsafe {
            device.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .max_lod(vk::LOD_CLAMP_NONE),
                None,
            )
        }?;
        Ok(Self {
            device: device.clone(),
            raw,
        })
    }

    fn raw(&self) -> vk::Sampler {
        self.raw
    }
}

impl Drop for OwnedSampler {
    fn drop(&mut self) {
        unsafe { self.device.destroy_sampler(self.raw, None) };
    }
}

/// 环境 cubemap 的三类视图：全链 cube（采样）、mip0 cube（捕获链内部的源）、
/// 每 mip 一张 2D-array（storage 写入）。
struct CubeViews {
    full: OwnedImageView,
    mip0: OwnedImageView,
    storage: Vec<OwnedImageView>,
}

/// DFG LUT：视图声明在图像之前，Rust 按声明序自动先拆视图再拆图像。
struct DfgLut {
    view: OwnedImageView,
    image: IblImage,
}

/// IBL 进程级图像/缓冲/采样器目标族。
///
/// 字段序即析构序：`views` 在 `cube` 之前，`dfg.view` 在 `dfg.image` 之前，零手写 Drop。
pub(crate) struct IblTargets {
    views: CubeViews,
    cube: IblImage,
    dfg: DfgLut,
    sampler: OwnedSampler,
    sh: GpuBuffer,
    stats: GpuBuffer,
    probe: GpuBuffer,
    partial: GpuBuffer,
    radiance: GpuBuffer,
}

impl IblTargets {
    pub(crate) fn new(ctx: &Context) -> Result<(Self, u32)> {
        let features = unsafe {
            ctx.instance
                .get_physical_device_format_properties(ctx.physical_device, IBL_FORMAT)
        }
        .optimal_tiling_features;
        let required = vk::FormatFeatureFlags::STORAGE_IMAGE
            | vk::FormatFeatureFlags::SAMPLED_IMAGE
            | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR;
        if !features.contains(required) {
            return Err(VulkanError::Init(format!(
                "IBL 格式 {IBL_FORMAT:?} 的 optimal tiling features {features:?} 不含所需 {required:?}，\
                 环境 cubemap / DFG LUT 无法按该使用角色建立（不静默降级）"
            )));
        }
        info!(
            "IBL 格式能力实测: {IBL_FORMAT:?} optimal features 含 STORAGE_IMAGE | SAMPLED_IMAGE | \
             SAMPLED_IMAGE_FILTER_LINEAR；环境 cube {IBL_CUBE_SIZE}²×{CUBE_LAYERS} 面 ×{IBL_CUBE_MIPS} 级，\
             DFG LUT {DFG_LUT_SIZE}²"
        );
        // 合成/透明前向的管线布局要 5 组 set（IBL 集在 group 4），设备下限 4 不够
        let max_sets = ctx.limits().max_bound_descriptor_sets;
        if max_sets < 5 {
            return Err(VulkanError::Init(format!(
                "设备 maxBoundDescriptorSets = {max_sets} < 5：合成/透明前向的管线布局需要 \
                 set0..set4，装不下 IBL 集"
            )));
        }
        let device = &ctx.device;

        let cube = create_image(
            ctx,
            vk::Extent3D {
                width: IBL_CUBE_SIZE,
                height: IBL_CUBE_SIZE,
                depth: 1,
            },
            IBL_CUBE_MIPS,
            CUBE_LAYERS,
            vk::ImageUsageFlags::STORAGE
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC,
            vk::ImageCreateFlags::CUBE_COMPATIBLE,
            "环境 cubemap",
        )?;
        let views = build_cube_views(device, cube.image)?;

        let dfg_image = create_image(
            ctx,
            vk::Extent3D {
                width: DFG_LUT_SIZE,
                height: DFG_LUT_SIZE,
                depth: 1,
            },
            1,
            1,
            vk::ImageUsageFlags::STORAGE
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC,
            vk::ImageCreateFlags::empty(),
            "DFG LUT",
        )?;
        let dfg_view = unsafe {
            OwnedImageView::create(
                device,
                dfg_image.image,
                vk::ImageViewType::TYPE_2D,
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1),
            )
        }?;
        let dfg = DfgLut {
            view: dfg_view,
            image: dfg_image,
        };

        let sampler = OwnedSampler::create_linear_clamp(device)?;
        let contract = ctx.memory_contract();
        let sh = GpuBuffer::create(device, contract, IBL_SH_BUFFER_SIZE, BufferRole::DeviceStorage)?;
        let stats = GpuBuffer::create(
            device,
            contract,
            IBL_STATS_BUFFER_SIZE,
            BufferRole::DeviceStorage,
        )?;
        let probe = GpuBuffer::create(
            device,
            contract,
            IBL_PROBE_BUFFER_SIZE,
            BufferRole::DeviceStorage,
        )?;
        let partial = GpuBuffer::create(
            device,
            contract,
            PARTIAL_BUFFER_SIZE,
            BufferRole::DeviceStorage,
        )?;
        let radiance = GpuBuffer::create(
            device,
            contract,
            RADIANCE_BUFFER_SIZE,
            BufferRole::DeviceStorage,
        )?;

        Ok((
            Self {
                views,
                cube,
                dfg,
                sampler,
                sh,
                stats,
                probe,
                partial,
                radiance,
            },
            max_sets,
        ))
    }

    #[must_use]
    pub(crate) fn cube_image(&self) -> vk::Image {
        self.cube.image
    }

    #[must_use]
    pub(crate) fn dfg_image(&self) -> vk::Image {
        self.dfg.image.image
    }

    #[must_use]
    pub(crate) fn full_view(&self) -> vk::ImageView {
        self.views.full.raw()
    }

    #[must_use]
    pub(crate) fn mip0_view(&self) -> vk::ImageView {
        self.views.mip0.raw()
    }

    #[must_use]
    pub(crate) fn storage_view(&self, mip: usize) -> vk::ImageView {
        self.views.storage[mip].raw()
    }

    #[must_use]
    pub(crate) fn dfg_view(&self) -> vk::ImageView {
        self.dfg.view.raw()
    }

    #[must_use]
    pub(crate) fn sampler(&self) -> vk::Sampler {
        self.sampler.raw()
    }

    #[must_use]
    pub(crate) fn sh_buffer(&self) -> BufferHandle {
        self.sh.buffer()
    }

    #[must_use]
    pub(crate) fn stats_buffer(&self) -> BufferHandle {
        self.stats.buffer()
    }

    #[must_use]
    pub(crate) fn probe_buffer(&self) -> BufferHandle {
        self.probe.buffer()
    }

    #[must_use]
    pub(crate) fn partial_buffer(&self) -> BufferHandle {
        self.partial.buffer()
    }

    #[must_use]
    pub(crate) fn radiance_buffer(&self) -> BufferHandle {
        self.radiance.buffer()
    }
}

/// 建一张 OPTIMAL tiling 的 2D 图并按需分配 dedicated memory。
fn create_image(
    ctx: &Context,
    extent: vk::Extent3D,
    mip_levels: u32,
    array_layers: u32,
    usage: vk::ImageUsageFlags,
    flags: vk::ImageCreateFlags,
    label: &str,
) -> Result<IblImage> {
    let device = &ctx.device;
    let image = unsafe {
        device.create_image(
            &vk::ImageCreateInfo::default()
                .flags(flags)
                .image_type(vk::ImageType::TYPE_2D)
                .format(IBL_FORMAT)
                .extent(extent)
                .mip_levels(mip_levels)
                .array_layers(array_layers)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::OPTIMAL)
                .usage(usage)
                .sharing_mode(vk::SharingMode::EXCLUSIVE)
                .initial_layout(vk::ImageLayout::UNDEFINED),
            None,
        )
    }?;
    let result =
        create_bound_image_memory(device, ctx.memory_contract(), image).map(|bound| IblImage {
            device: device.clone(),
            image,
            memory: bound.memory,
        });
    match result {
        Ok(image) => {
            ctx.name_object(image.image, &format!("ibl_image: {label}"));
            Ok(image)
        }
        Err(e) => {
            unsafe { device.destroy_image(image, None) };
            Err(e)
        }
    }
}

/// 环境 cubemap 的三类视图（全链 cube / mip0 cube / 每级 2D-array）。
fn build_cube_views(device: &Device, image: vk::Image) -> Result<CubeViews> {
    let full = unsafe {
        OwnedImageView::create(
            device,
            image,
            vk::ImageViewType::CUBE,
            vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .base_mip_level(0)
                .level_count(IBL_CUBE_MIPS)
                .layer_count(CUBE_LAYERS),
        )
    }?;
    let mip0 = unsafe {
        OwnedImageView::create(
            device,
            image,
            vk::ImageViewType::CUBE,
            vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .base_mip_level(0)
                .level_count(1)
                .layer_count(CUBE_LAYERS),
        )
    }?;
    let mut storage = Vec::with_capacity(IBL_CUBE_MIPS as usize);
    for mip in 0..IBL_CUBE_MIPS {
        storage.push(unsafe {
            OwnedImageView::create(
                device,
                image,
                vk::ImageViewType::TYPE_2D_ARRAY,
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .base_mip_level(mip)
                    .level_count(1)
                    .layer_count(CUBE_LAYERS),
            )
        }?);
    }
    Ok(CubeViews {
        full,
        mip0,
        storage,
    })
}
