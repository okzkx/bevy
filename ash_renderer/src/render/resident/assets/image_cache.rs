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

/// 贴图驻留缓存：资产身份 → (贴图, 上传票据, 描述符槽)。
#[derive(bevy::prelude::Resource, Default)]
pub struct ImageCache {
    resident: HashMap<AssetId<BevyImage>, (GpuImage, Ticket, SlotBinding)>,
    /// 替换/卸载换下的旧图或发布失败的在飞新图（连同其上传票据）：等图形 fence + 上传票据双条件满足才销毁。
    graveyard: Vec<(GpuImage, Ticket)>,
}

impl ImageCache {
    #[must_use]
    pub fn resident(&self, id: AssetId<BevyImage>) -> Option<Ticket> {
        self.resident.get(&id).map(|(_, ticket, _)| *ticket)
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
            .map(|(image, _, _)| image.alloc_bytes())
            .sum()
    }

    /// 将一张已提交上传但未能完成描述符发布的在飞 `GpuImage` 移入延迟回收队列，
    /// 防止错误路径提前 Drop 仍在 transfer 队列中的图像句柄。
    pub fn defer_destroy(&mut self, image: GpuImage, ticket: Ticket) {
        self.graveyard.push((image, ticket));
    }

    /// 同身份内容替换：旧图进待销毁账，旧槽位交回表（未驻留的身份直接登记）。
    /// **必须在 [`BindlessTextureTable::publish`] 之后调用**：先发布再交回，同参数采样器的
    /// 引用数才不会中途归零。
    pub fn swap_commit(
        &mut self,
        id: AssetId<BevyImage>,
        image: GpuImage,
        ticket: Ticket,
        slots: SlotBinding,
        tables: &mut BindlessTextureTable,
    ) {
        self.retire(id, tables);
        self.resident.insert(id, (image, ticket, slots));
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
        let Some((image, ticket, slots)) = self.resident.remove(&id) else {
            return false;
        };
        self.graveyard.push((image, ticket));
        tables.retire(slots);
        true
    }

    #[must_use]
    pub fn image(&self, id: AssetId<BevyImage>) -> Option<&GpuImage> {
        self.resident.get(&id).map(|(image, _, _)| image)
    }

    #[must_use]
    pub fn slots(&self, id: AssetId<BevyImage>) -> Option<SlotBinding> {
        self.resident.get(&id).map(|(_, _, slots)| *slots)
    }
}
