//! 单组描述符集布局 + 池 + 已分配集的标准 RAII 封装。
//!
//! 复用 [`allocate_descriptor_sets_with_pool`] 自动推导池容量与 `UPDATE_AFTER_BIND` 旗标；
//! 构造途中任一步失败自动清理已建句柄，析构严格按「先毁池、再毁布局」执行，供各渲染特性包共用。

use ash::{vk, Device};

use crate::error::Result;

use super::descriptor_pool::allocate_descriptor_sets_with_pool;
use super::set_layout::{DescSet, SetLayout, SetLayoutDesc};

/// 单组静态描述符集布局、池与已分配集（RAII，零手写局部回滚）。
pub struct OwnedSetGroup {
    device: Device,
    desc: &'static SetLayoutDesc,
    pool: vk::DescriptorPool,
    layout: vk::DescriptorSetLayout,
    sets: Vec<vk::DescriptorSet>,
}

impl OwnedSetGroup {
    /// 按布局声明建布局、描述符池并分配 `count` 份描述符集；任一步失败零泄漏。
    ///
    /// # Errors
    /// 声明自检不通过、数量为 0，或 Vulkan 创建/分配失败。
    pub fn new(device: &Device, desc: &'static SetLayoutDesc, count: u32) -> Result<Self> {
        let layout = desc.create(device)?;
        let (pool, sets) =
            unsafe { allocate_descriptor_sets_with_pool(device, &[(desc, layout, count)]) }
                .inspect_err(|_| unsafe {
                    device.destroy_descriptor_set_layout(layout, None);
                })?;
        Ok(Self {
            device: device.clone(),
            desc,
            pool,
            layout,
            sets,
        })
    }

    /// 带声明标签的描述符集布局句柄（用于向 `SetLayouts` 登记）。
    #[must_use]
    pub fn layout(&self) -> SetLayout {
        SetLayout::new(self.desc, self.layout)
    }

    /// 原始 Vulkan 布局句柄。
    #[must_use]
    pub fn raw_layout(&self) -> vk::DescriptorSetLayout {
        self.layout
    }

    /// 第 `index` 份带声明标签的描述符集（录制绑定用）。
    #[must_use]
    pub fn set(&self, index: usize) -> DescSet {
        DescSet::new(self.desc, self.sets[index])
    }

    /// 第 `index` 份原始 Vulkan 描述符集句柄（写入器 `DescriptorWriter` 用）。
    #[must_use]
    pub fn raw_set(&self, index: usize) -> vk::DescriptorSet {
        self.sets[index]
    }

    /// 全部已分配原始描述符集切片。
    #[must_use]
    pub fn sets(&self) -> &[vk::DescriptorSet] {
        &self.sets
    }

    /// 已分配的描述符集份数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.sets.len()
    }

    /// 是否为空（正常构造至少分配 1 份，总为 `false`）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sets.is_empty()
    }
}

impl Drop for OwnedSetGroup {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device.destroy_descriptor_set_layout(self.layout, None);
        }
    }
}
