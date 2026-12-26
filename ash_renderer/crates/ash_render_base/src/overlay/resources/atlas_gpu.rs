//! overlay 字体图集与用户贴图的 GPU 生命周期管理及延迟回收（graveyard）。
//!
//! 统一封装 RGBA8 UNORM 单级 `GpuImage` 创建、staging 批次提交与 bindless 槽位发布，
//! 消除上层重复的 Vulkan 纹理上传模板代码；本结构由 [`super::super::OverlayGpu`] 独占持有。

use std::collections::HashMap;

use ash::vk;
use bevy::image::ImageSamplerDescriptor;
use bevy::log::debug;

use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::asset::image_spec::ImageSpec;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::device::sampler::sampler_key;
use ash_render_core::core::device::transfer::{StagingImageCopy, Ticket, UploadBatch, Uploader};
use ash_render_core::resident::assets::gpu_image::GpuImage;
use ash_render_core::resident::tables::bindless_texture_table::{BindlessTextureTable, SlotBinding};

/// 一代图集/用户贴图的 GPU 资源与 bindless 槽位。
struct AtlasSlot {
    image: GpuImage,
    ticket: Ticket,
    slots: SlotBinding,
}

/// overlay 字体图集与用户贴图 GPU 账面（由 `OverlayGpu` 独占，不单独作为 ECS 资源）。
#[derive(Default)]
pub(crate) struct AtlasGpu {
    /// 当前在用的字体图集代（最近一次整传）。
    current: Option<AtlasSlot>,
    /// 用户贴图（egui `Managed(n > 0)`）。
    user: HashMap<u64, AtlasSlot>,
    /// 换下或释放的旧代图像与票据；在双条件（在飞帧 + 上传票据）齐备后由 [`Self::drain_graveyard`] 销毁。
    graveyard: Vec<(GpuImage, Ticket)>,
    /// 已整传的字体图集代数。
    uploaded_generation: u64,
    /// 本轮加载期间的图集换代次数、终态尺寸、排空次数与销毁张数（供加载收尾汇总日志）。
    load_installs: u64,
    last_extent: [u32; 2],
    load_drain_calls: u64,
    load_drained_images: u64,
}

/// 统一上传一张 gamma 域 RGBA8 UNORM、LINEAR、单级贴图，并发布到 bindless 表新槽。
fn upload_rgba8_texture(
    ctx: &Context,
    tables: &mut BindlessTextureTable,
    uploader: &mut Uploader,
    rgba8: &[u8],
    extent: [u32; 2],
    role: &str,
) -> Result<(GpuImage, Ticket, SlotBinding)> {
    let expected = (extent[0] as usize)
        .checked_mul(extent[1] as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| VulkanError::Contract(format!("{role} 尺寸溢出：{extent:?}")))?;
    if extent[0] == 0 || extent[1] == 0 || rgba8.len() != expected {
        return Err(VulkanError::Contract(format!(
            "{role} 像素长度不匹配：尺寸 {}×{} 期望 {expected}B，实际 {}B",
            extent[0],
            extent[1],
            rgba8.len()
        )));
    }
    let spec = ImageSpec {
        width: extent[0],
        height: extent[1],
        format: vk::Format::R8G8B8A8_UNORM,
        mip_levels: 1,
        sampler: ImageSamplerDescriptor::linear(),
    };
    let sharing = ctx.sharing_families();
    let gpu_image = GpuImage::create(
        &ctx.device,
        &ctx.instance,
        ctx.physical_device,
        ctx.memory_contract(),
        &spec,
        &sharing,
    )?;
    let batch = UploadBatch {
        staging: rgba8.to_vec(),
        image_uploads: vec![StagingImageCopy {
            image: gpu_image.image(),
            src_offset: 0,
            width: spec.width,
            height: spec.height,
            mip_levels: 1,
            format: spec.format,
        }],
        ..Default::default()
    };
    let ticket = uploader
        .submit_batch(batch)?
        .ok_or_else(|| VulkanError::Init(format!("{role} 批未产生提交（staging 非空）")))?;
    // 槽位发布失败时先等上传完成再释放 GpuImage，避免在飞传输命令访问已销毁图像。
    let slots = match tables.publish(gpu_image.view(), &sampler_key(&spec.sampler)) {
        Ok(slots) => slots,
        Err(err) => {
            let _ = uploader.wait_until(ticket);
            return Err(err);
        }
    };
    Ok((gpu_image, ticket, slots))
}

impl AtlasGpu {
    #[must_use]
    pub(crate) fn generation(&self) -> u64 {
        self.uploaded_generation
    }

    #[must_use]
    pub(crate) fn graveyard_len(&self) -> usize {
        self.graveyard.len()
    }

    #[must_use]
    pub(crate) fn current_slots(&self) -> Option<SlotBinding> {
        self.current.as_ref().map(|slot| slot.slots)
    }

    #[must_use]
    pub(crate) fn user_slots(&self, id: u64) -> Option<SlotBinding> {
        self.user.get(&id).map(|slot| slot.slots)
    }

    /// 整传并安装新一代字体图集；旧代槽位交回表并入 graveyard。
    pub(crate) fn upload_font_atlas(
        &mut self,
        ctx: &Context,
        tables: &mut BindlessTextureTable,
        uploader: &mut Uploader,
        rgba8: &[u8],
        extent: [u32; 2],
        generation: u64,
    ) -> Result<(Ticket, SlotBinding)> {
        let (image, ticket, slots) =
            upload_rgba8_texture(ctx, tables, uploader, rgba8, extent, "字体图集")?;
        if let Some(old) = self.current.replace(AtlasSlot {
            image,
            ticket,
            slots,
        }) {
            tables.retire(old.slots);
            self.graveyard.push((old.image, old.ticket));
        }
        self.uploaded_generation = generation;
        self.load_installs += 1;
        self.last_extent = extent;
        Ok((ticket, slots))
    }

    /// 整传并安装一张用户贴图；同 id 重传时旧资源进 graveyard。
    pub(crate) fn upload_user_texture(
        &mut self,
        ctx: &Context,
        tables: &mut BindlessTextureTable,
        uploader: &mut Uploader,
        id: u64,
        rgba8: &[u8],
        extent: [u32; 2],
    ) -> Result<(Ticket, SlotBinding)> {
        let (image, ticket, slots) =
            upload_rgba8_texture(ctx, tables, uploader, rgba8, extent, "用户贴图")?;
        if let Some(old) = self.user.insert(
            id,
            AtlasSlot {
                image,
                ticket,
                slots,
            },
        ) {
            tables.retire(old.slots);
            self.graveyard.push((old.image, old.ticket));
        }
        Ok((ticket, slots))
    }

    /// 释放用户贴图（幂等）：槽位交回表，GPU 资源连同票据进 graveyard 等统一排空。
    pub(crate) fn free_user(&mut self, tables: &mut BindlessTextureTable, id: u64) {
        if let Some(slot) = self.user.remove(&id) {
            tables.retire(slot.slots);
            self.graveyard.push((slot.image, slot.ticket));
        }
    }

    /// 取走自上次汇总以来的图集换代与排空统计 `(代次, 终态尺寸, 排空次数, 销毁张数)`。
    pub(crate) fn take_load_summary(&mut self) -> Option<(u64, [u32; 2], u64, u64)> {
        if self.load_installs == 0 && self.load_drain_calls == 0 {
            return None;
        }
        let summary = (
            self.load_installs,
            self.last_extent,
            self.load_drain_calls,
            self.load_drained_images,
        );
        self.load_installs = 0;
        self.load_drain_calls = 0;
        self.load_drained_images = 0;
        Some(summary)
    }

    /// 排空 graveyard：先 `wait_draws` 等在飞帧用完，再等旧代里最大的上传票据完成，然后销毁。
    pub(crate) fn drain_graveyard(
        &mut self,
        uploader: &Uploader,
        wait_draws: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        if self.graveyard.is_empty() {
            return Ok(());
        }
        wait_draws()?;
        let max_ticket = self
            .graveyard
            .iter()
            .map(|(_, ticket)| *ticket)
            .max()
            .unwrap_or(0);
        uploader.wait_until(max_ticket)?;
        let count = self.graveyard.len();
        self.graveyard.clear();
        self.load_drain_calls += 1;
        self.load_drained_images += count as u64;
        debug!("图集待回收队列排空：销毁 {count} 张旧代（双条件齐备后）");
        Ok(())
    }
}
