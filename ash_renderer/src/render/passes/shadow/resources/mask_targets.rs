//! 独立屏幕阴影遮罩目标族（`R8_UNORM`）：
//! - 每帧槽 2 张全分辨率 `R8_UNORM` 附件（`raw` 给 ScreenShadow 输出，`final` 给可选双边去噪输出）；
//! - 1 张 1×1 白 dummy（值 1.0，`SHADER_READ_ONLY_OPTIMAL`），供关档帧恒绑进合成 set7 保持逐位恒等；
//! - 布局与描述符池在构造期建一次，[`ShadowMaskTargets::ensure`] 在尺寸变化时幂等重建附件并重写描述符。

use ash::{vk, Device};

use crate::common::error::Result;
use crate::render::core::binding::descriptor_writer::DescriptorWriter;
use crate::render::core::binding::set_layout::{
    BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use crate::render::core::device::buffer::create_bound_image_memory;
use crate::render::{Context, MAX_FRAMES_IN_FLIGHT};

/// 屏幕阴影遮罩附件格式：8-bit 单通道归一化可见度（1600×900 仅 1.37 MiB/张）。
pub const SHADOW_MASK_FORMAT: vk::Format = vk::Format::R8_UNORM;

/// 屏幕阴影遮罩采样集（供 `shadow_denoise` set2 与 `gbuffer_composite` set7 共用）。
pub(crate) static SHADOW_MASK_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "shadow_mask",
    &[BindingDesc::new(
        0,
        DescKind::SampledImage,
        vk::ShaderStageFlags::FRAGMENT,
    )],
);

/// 全分辨率屏幕阴影遮罩目标族（resize 级）。
pub struct ShadowMaskTargets {
    device: Device,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    extent: vk::Extent2D,
    raw: Vec<MaskImage>,
    raw_views: Vec<vk::ImageView>,
    final_img: Vec<MaskImage>,
    final_views: Vec<vk::ImageView>,
    raw_sets: Vec<vk::DescriptorSet>,
    final_sets: Vec<vk::DescriptorSet>,
    dummy: Option<MaskImage>,
    dummy_view: vk::ImageView,
    dummy_set: vk::DescriptorSet,
}

impl ShadowMaskTargets {
    pub fn new(ctx: &Context, extent: vk::Extent2D) -> Result<Self> {
        let device = &ctx.device;
        let mut this = Self {
            device: device.clone(),
            set_layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            extent: vk::Extent2D::default(),
            raw: Vec::new(),
            raw_views: Vec::new(),
            final_img: Vec::new(),
            final_views: Vec::new(),
            raw_sets: Vec::new(),
            final_sets: Vec::new(),
            dummy: None,
            dummy_view: vk::ImageView::null(),
            dummy_set: vk::DescriptorSet::null(),
        };
        this.set_layout = SHADOW_MASK_SET_DESC.create(device)?;
        // 每槽 raw + final 两份集，外加 1 份关档 dummy 集
        let total_sets = (MAX_FRAMES_IN_FLIGHT * 2 + 1) as u32;
        let pool_sizes = SHADOW_MASK_SET_DESC.pool_sizes_vec(total_sets);
        this.pool = unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(total_sets)
                    .pool_sizes(&pool_sizes),
                None,
            )?
        };
        let layouts = vec![this.set_layout; total_sets as usize];
        let sets = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(this.pool)
                    .set_layouts(&layouts),
            )?
        };
        this.raw_sets = sets[..MAX_FRAMES_IN_FLIGHT].to_vec();
        this.final_sets = sets[MAX_FRAMES_IN_FLIGHT..MAX_FRAMES_IN_FLIGHT * 2].to_vec();
        this.dummy_set = sets[MAX_FRAMES_IN_FLIGHT * 2];

        this.init_dummy(ctx)?;
        this.ensure(ctx, extent)?;
        Ok(this)
    }

    fn init_dummy(&mut self, ctx: &Context) -> Result<()> {
        let device = &ctx.device;
        let extent = vk::Extent2D {
            width: 1,
            height: 1,
        };
        let img = create_mask_image(
            ctx,
            extent,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
        )?;
        self.dummy_view = create_mask_view(device, img.image)?;
        let mut writer = DescriptorWriter::new(&SHADOW_MASK_SET_DESC, self.dummy_set);
        writer.image(
            0,
            self.dummy_view,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        );
        writer.submit(device)?;
        let raw = img.image;
        self.dummy = Some(img);
        clear_dummy_to_white(ctx, raw)
    }

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下幂等重建 `raw` / `final` 附件。
    pub fn ensure_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        let size = vk::Extent2D {
            width: extent.width.max(1),
            height: extent.height.max(1),
        };
        if self.extent == size && !self.raw.is_empty() {
            return Ok(());
        }
        self.rebuild_targets_inner(ctx, size)
    }

    /// 尺寸变化时幂等重建 `raw` / `final` 附件并重写对应描述符集。
    pub fn ensure(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        let size = vk::Extent2D {
            width: extent.width.max(1),
            height: extent.height.max(1),
        };
        if self.extent == size && !self.raw.is_empty() {
            return Ok(());
        }
        if !self.raw.is_empty() {
            unsafe { ctx.device.device_wait_idle() }?;
        }
        self.rebuild_targets_inner(ctx, size)
    }

    fn rebuild_targets_inner(&mut self, ctx: &Context, size: vk::Extent2D) -> Result<()> {
        let device = &ctx.device;
        self.drop_targets();
        let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT
            | vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::TRANSFER_SRC;
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            let raw = create_mask_image(ctx, size, usage)?;
            let raw_view = create_mask_view(device, raw.image)?;
            let fin = create_mask_image(ctx, size, usage)?;
            let fin_view = create_mask_view(device, fin.image)?;
            ctx.name_object(raw.image, &format!("shadow_mask_raw_{slot}"));
            ctx.name_object(fin.image, &format!("shadow_mask_final_{slot}"));
            self.raw.push(raw);
            self.raw_views.push(raw_view);
            self.final_img.push(fin);
            self.final_views.push(fin_view);

            let mut wr = DescriptorWriter::new(&SHADOW_MASK_SET_DESC, self.raw_sets[slot]);
            wr.image(0, raw_view, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
            wr.submit(device)?;

            let mut wf = DescriptorWriter::new(&SHADOW_MASK_SET_DESC, self.final_sets[slot]);
            wf.image(0, fin_view, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
            wf.submit(device)?;
        }
        self.extent = size;
        Ok(())
    }

    fn drop_targets(&mut self) {
        for view in self
            .raw_views
            .drain(..)
            .chain(self.final_views.drain(..))
        {
            unsafe { self.device.destroy_image_view(view, None) };
        }
        self.raw.clear();
        self.final_img.clear();
        self.extent = vk::Extent2D::default();
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        SetLayout::new(&SHADOW_MASK_SET_DESC, self.set_layout)
    }

    pub fn extent(&self) -> vk::Extent2D {
        self.extent
    }

    #[must_use]
    pub fn raw_image(&self, slot: usize) -> vk::Image {
        self.raw[slot].image
    }

    #[must_use]
    pub fn raw_view(&self, slot: usize) -> vk::ImageView {
        self.raw_views[slot]
    }

    #[must_use]
    pub fn final_image(&self, slot: usize) -> vk::Image {
        self.final_img[slot].image
    }

    #[must_use]
    pub fn final_view(&self, slot: usize) -> vk::ImageView {
        self.final_views[slot]
    }

    #[must_use]
    pub fn raw_set(&self, slot: usize) -> DescSet {
        DescSet::new(&SHADOW_MASK_SET_DESC, self.raw_sets[slot])
    }

    #[must_use]
    pub fn final_set(&self, slot: usize) -> DescSet {
        DescSet::new(&SHADOW_MASK_SET_DESC, self.final_sets[slot])
    }

    #[must_use]
    pub fn dummy_set(&self) -> DescSet {
        DescSet::new(&SHADOW_MASK_SET_DESC, self.dummy_set)
    }
}

impl Drop for ShadowMaskTargets {
    fn drop(&mut self) {
        self.drop_targets();
        if self.dummy_view != vk::ImageView::null() {
            unsafe { self.device.destroy_image_view(self.dummy_view, None) };
        }
        self.dummy = None;
        unsafe {
            if self.pool != vk::DescriptorPool::null() {
                self.device.destroy_descriptor_pool(self.pool, None);
            }
            if self.set_layout != vk::DescriptorSetLayout::null() {
                self.device
                    .destroy_descriptor_set_layout(self.set_layout, None);
            }
        }
    }
}

struct MaskImage {
    device: Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
}

impl Drop for MaskImage {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_image(self.image, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

fn color_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .level_count(1)
        .layer_count(1)
}

fn create_mask_image(
    ctx: &Context,
    extent: vk::Extent2D,
    usage: vk::ImageUsageFlags,
) -> Result<MaskImage> {
    let device = &ctx.device;
    let image = unsafe {
        device.create_image(
            &vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(SHADOW_MASK_FORMAT)
                .extent(vk::Extent3D {
                    width: extent.width.max(1),
                    height: extent.height.max(1),
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::OPTIMAL)
                .usage(usage)
                .sharing_mode(vk::SharingMode::EXCLUSIVE)
                .initial_layout(vk::ImageLayout::UNDEFINED),
            None,
        )
    }?;
    let bound = create_bound_image_memory(device, ctx.memory_contract(), image)
        .inspect_err(|_| unsafe { device.destroy_image(image, None) })?;
    Ok(MaskImage {
        device: device.clone(),
        image,
        memory: bound.memory,
    })
}

fn create_mask_view(device: &Device, image: vk::Image) -> Result<vk::ImageView> {
    Ok(unsafe {
        device.create_image_view(
            &vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(SHADOW_MASK_FORMAT)
                .subresource_range(color_range()),
            None,
        )
    }?)
}

/// 一次性把 1×1 dummy 清为 1.0 并迁至 `SHADER_READ_ONLY_OPTIMAL`。
fn clear_dummy_to_white(ctx: &Context, image: vk::Image) -> Result<()> {
    let device = &ctx.device;
    let range = color_range();
    let pool = unsafe {
        device.create_command_pool(
            &vk::CommandPoolCreateInfo::default()
                .queue_family_index(ctx.queue_family_index)
                .flags(vk::CommandPoolCreateFlags::TRANSIENT),
            None,
        )?
    };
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
            let to_clear = vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(image)
                .subresource_range(range)
                .src_access_mask(vk::AccessFlags::empty())
                .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE);
            device.cmd_pipeline_barrier(
                cb,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[to_clear],
            );
            let white = vk::ClearColorValue {
                float32: [1.0, 0.0, 0.0, 0.0],
            };
            device.cmd_clear_color_image(
                cb,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &white,
                &[range],
            );
            let to_read = vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(image)
                .subresource_range(range)
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ);
            device.cmd_pipeline_barrier(
                cb,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[to_read],
            );
            device.end_command_buffer(cb)?;
            let submit = vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cb));
            device.queue_submit(ctx.queue, &[submit], vk::Fence::null())?;
            device.queue_wait_idle(ctx.queue)?;
            Ok(())
        })()
    };
    unsafe { device.destroy_command_pool(pool, None) };
    result
}
