//! 贴图驻留缓存：按资产身份持有 `GpuImage`、上传票据与 bindless 描述符槽位，
//! 并负责旧图与发布失败在飞图的双条件延迟销毁。

use std::collections::HashMap;

use bevy::asset::AssetId;
use bevy::image::Image as BevyImage;
use bevy::log::debug;

use crate::common::error::Result;
use crate::render::core::device::transfer::{Ticket, Uploader};
use crate::render::resident::tables::bindless_texture_table::{BindlessTextureTable, SlotBinding};

use super::gpu_image::GpuImage;

/// 驻留贴图的 Mipmap 流送元信息（记录当前所在层级与原图全尺寸，供预算降级与统计只读）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageMipInfo {
    /// 当前已驻留的起始 mip 级（0 = 全高清，>0 = 低清尾部子链）。
    pub resident_base_mip: u32,
    /// 原图 level-0 宽高与完整 mip 级数。
    pub full_width: u32,
    pub full_height: u32,
    pub full_mip_levels: u32,
    /// 可降级到的低清保底起始级（0 = 不支持流送降级或原图已够小）。
    pub tail_base_mip: u32,
}

impl ImageMipInfo {
    /// 非流送全量贴图的默认元信息。
    #[must_use]
    pub fn full_static(image: &GpuImage) -> Self {
        Self {
            resident_base_mip: 0,
            full_width: image.width(),
            full_height: image.height(),
            full_mip_levels: image.mip_levels(),
            tail_base_mip: 0,
        }
    }

    /// 是否支持按预算降级到更粗的尾部 Mip 而不整张淘汰。
    #[must_use]
    pub fn streamable(self) -> bool {
        self.tail_base_mip > 0
    }
}

/// 贴图驻留缓存：资产身份 → (贴图, 上传票据, 描述符槽, Mip 流送元信息)。
#[derive(bevy::prelude::Resource, Default)]
pub struct ImageCache {
    resident: HashMap<AssetId<BevyImage>, (GpuImage, Ticket, SlotBinding, ImageMipInfo)>,
    /// 替换/卸载换下的旧图或发布失败的在飞新图（连同其上传票据）：等图形 fence + 上传票据双条件满足才销毁。
    graveyard: Vec<(GpuImage, Ticket)>,
}

impl ImageCache {
    #[must_use]
    pub fn resident(&self, id: AssetId<BevyImage>) -> Option<Ticket> {
        self.resident.get(&id).map(|(_, ticket, _, _)| *ticket)
    }

    #[must_use]
    pub fn resident_count(&self) -> usize {
        self.resident.len()
    }

    #[must_use]
    pub fn graveyard_len(&self) -> usize {
        self.graveyard.len()
    }

    #[must_use]
    pub fn resident_bytes(&self) -> u64 {
        self.resident
            .values()
            .map(|(image, _, _, _)| image.alloc_bytes())
            .sum()
    }

    /// 将一张已提交上传但未能完成描述符发布的在飞 `GpuImage` 移入延迟回收队列，
    /// 防止错误路径提前 Drop 仍在 transfer 队列中的图像句柄。
    pub fn defer_destroy(&mut self, image: GpuImage, ticket: Ticket) {
        self.graveyard.push((image, ticket));
    }

    /// 同身份内容替换（非流送默认元信息）：旧图进待销毁账，旧槽位交回表。
    #[allow(dead_code)]
    pub fn swap_commit(
        &mut self,
        id: AssetId<BevyImage>,
        image: GpuImage,
        ticket: Ticket,
        slots: SlotBinding,
        tables: &mut BindlessTextureTable,
    ) {
        let info = ImageMipInfo::full_static(&image);
        self.swap_commit_with_mip(id, image, ticket, slots, info, tables);
    }

    /// 同身份内容或 Mip 级别替换：旧图进待销毁账，旧槽位交回表（未驻留的身份直接登记）。
    /// **必须在 [`BindlessTextureTable::publish`] 之后调用**：先发布再交回，同参数采样器的
    /// 引用数才不会中途归零。
    pub fn swap_commit_with_mip(
        &mut self,
        id: AssetId<BevyImage>,
        image: GpuImage,
        ticket: Ticket,
        slots: SlotBinding,
        mip_info: ImageMipInfo,
        tables: &mut BindlessTextureTable,
    ) {
        self.retire(id, tables);
        self.resident.insert(id, (image, ticket, slots, mip_info));
    }

    /// 两个条件都满足才销毁旧图：`wait_draws` 等全部帧槽 fence，`uploader` 等上传票据。
    ///
    /// # Errors
    /// 等待失败（旧图保留，下帧重试）。
    pub fn drain_graveyard(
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
        debug!("贴图待回收队列排空:销毁 {count} 张旧图（双条件齐备:图形最后使用 + 上传票据）");
        Ok(())
    }

    /// 卸载：旧图进待销毁账，槽位交回表（采样器是否回收由表按引用数决定）。
    pub fn retire(&mut self, id: AssetId<BevyImage>, tables: &mut BindlessTextureTable) -> bool {
        let Some((image, ticket, slots, _)) = self.resident.remove(&id) else {
            return false;
        };
        self.graveyard.push((image, ticket));
        tables.retire(slots);
        true
    }

    #[must_use]
    pub fn image(&self, id: AssetId<BevyImage>) -> Option<&GpuImage> {
        self.resident.get(&id).map(|(image, _, _, _)| image)
    }

    #[must_use]
    pub fn slots(&self, id: AssetId<BevyImage>) -> Option<SlotBinding> {
        self.resident.get(&id).map(|(_, _, slots, _)| *slots)
    }

    #[must_use]
    pub fn mip_info(&self, id: AssetId<BevyImage>) -> Option<ImageMipInfo> {
        self.resident.get(&id).map(|(_, _, _, info)| *info)
    }

    /// 只读遍历全部驻留贴图及其 Mip 流送元信息（供统计与预算汇总）。
    pub fn iter_resident(
        &self,
    ) -> impl Iterator<Item = (AssetId<BevyImage>, &GpuImage, ImageMipInfo)> + '_ {
        self.resident
            .iter()
            .map(|(id, (image, _, _, info))| (*id, image, *info))
    }
}
