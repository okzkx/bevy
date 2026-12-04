use ash::{vk, Device};

use crate::common::error::{Result, VulkanError};

use super::binding_desc::BindingDesc;
use super::desc_kind::DescKind;

/// 一个描述符集布局的完整声明。`name` 是它在 [`SetLayouts`] 里的身份，全局唯一。
#[derive(Debug)]
pub struct SetLayoutDesc {
    pub name: &'static str,
    pub bindings: &'static [BindingDesc],
    pub flags: vk::DescriptorSetLayoutCreateFlags,
}

impl SetLayoutDesc {
    pub(crate) const fn new(name: &'static str, bindings: &'static [BindingDesc]) -> Self {
        Self {
            name,
            bindings,
            flags: vk::DescriptorSetLayoutCreateFlags::empty(),
        }
    }

    pub(crate) fn binding(&self, binding: u32) -> Option<&BindingDesc> {
        self.bindings.iter().find(|b| b.binding == binding)
    }

    /// 宿主侧自检：编号不重、数量与阶段非空、UPDATE_AFTER_BIND 三层配套里的布局层，
    /// 以及 UAB 只用在设备启用了的描述符种类上。返回全部问题，空 = 通过。
    pub(crate) fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.bindings.is_empty() {
            out.push("没有任何 binding".to_owned());
        }
        for (i, b) in self.bindings.iter().enumerate() {
            if self.bindings[..i]
                .iter()
                .any(|prev| prev.binding == b.binding)
            {
                out.push(format!("b{} 重复声明", b.binding));
            }
            if b.count == 0 {
                out.push(format!("b{} 描述符数量为 0", b.binding));
            }
            if b.stages.is_empty() {
                out.push(format!("b{} 没有可见阶段", b.binding));
            }
            if b.flags
                .contains(vk::DescriptorBindingFlags::UPDATE_AFTER_BIND)
            {
                // VUID-VkDescriptorSetLayoutCreateInfo-flags-03000
                if !self
                    .flags
                    .contains(vk::DescriptorSetLayoutCreateFlags::UPDATE_AFTER_BIND_POOL)
                {
                    out.push(format!(
                        "b{} 带 UPDATE_AFTER_BIND，布局缺 UPDATE_AFTER_BIND_POOL",
                        b.binding
                    ));
                }
                // Context 只启用了 descriptorBindingSampledImageUpdateAfterBind（覆盖 sampled image 与 sampler）
                if !matches!(b.kind, DescKind::SampledImage | DescKind::Sampler) {
                    out.push(format!(
                        "b{} 是 {:?}，设备没启用这一类的 UPDATE_AFTER_BIND",
                        b.binding, b.kind
                    ));
                }
            }
        }
        out
    }

    /// 布局带 UPDATE_AFTER_BIND_POOL 时，配套的 pool 也必须带 UPDATE_AFTER_BIND 旗标
    ///（VUID-03000 三层配套的 pool 层，由声明推导）。
    pub(crate) const fn needs_uab_pool(&self) -> bool {
        self.flags
            .contains(vk::DescriptorSetLayoutCreateFlags::UPDATE_AFTER_BIND_POOL)
    }

    /// 把 `set_count` 份该布局的集对 pool 的消耗累加进 `out`（按描述符种类聚合）。
    /// 分配即按布局全 binding 扣，与是否写入无关（Vulkan 的 pool 记账口径）。
    pub(crate) fn add_pool_sizes(&self, out: &mut Vec<vk::DescriptorPoolSize>, set_count: u32) {
        for b in self.bindings {
            let total = b.count * set_count;
            if let Some(slot) = out.iter_mut().find(|s| s.ty == b.kind.vk()) {
                slot.descriptor_count += total;
            } else {
                out.push(
                    vk::DescriptorPoolSize::default()
                        .ty(b.kind.vk())
                        .descriptor_count(total),
                );
            }
        }
    }

    /// 单份布局 `set_count` 份集的 pool 消耗（单布局 pool 直接用）。
    pub(crate) fn pool_sizes_vec(&self, set_count: u32) -> Vec<vk::DescriptorPoolSize> {
        let mut out = Vec::new();
        self.add_pool_sizes(&mut out, set_count);
        out
    }

    /// binding 表是否为“0..N 连续的单个 storage buffer”——`storage_sets` 的
    /// 前提形状。是则返回 N。
    pub(crate) fn dense_storage(&self) -> Option<u32> {
        for (i, b) in self.bindings.iter().enumerate() {
            if b.binding != i as u32
                || b.count != 1
                || b.kind != DescKind::StorageBuffer
                || !b.flags.is_empty()
            {
                return None;
            }
        }
        u32::try_from(self.bindings.len()).ok().filter(|n| *n > 0)
    }

    /// 自检后建 Vulkan 布局；binding 旗标经 `BindingFlagsCreateInfo` 挂入。
    ///
    /// # Errors
    /// 自检不通过，或布局创建失败。
    pub(crate) fn create(&self, device: &Device) -> Result<vk::DescriptorSetLayout> {
        let problems = self.problems();
        if !problems.is_empty() {
            return Err(VulkanError::Init(format!(
                "描述符集布局 {} 声明有误：{}",
                self.name,
                problems.join("；")
            )));
        }
        let bindings: Vec<vk::DescriptorSetLayoutBinding> = self
            .bindings
            .iter()
            .map(|b| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(b.binding)
                    .descriptor_type(b.kind.vk())
                    .descriptor_count(b.count)
                    .stage_flags(b.stages)
            })
            .collect();
        let binding_flags: Vec<vk::DescriptorBindingFlags> =
            self.bindings.iter().map(|b| b.flags).collect();
        let mut flags_info =
            vk::DescriptorSetLayoutBindingFlagsCreateInfo::default().binding_flags(&binding_flags);
        let mut info = vk::DescriptorSetLayoutCreateInfo::default()
            .flags(self.flags)
            .bindings(&bindings);
        if binding_flags.iter().any(|f| !f.is_empty()) {
            info = info.push_next(&mut flags_info);
        }
        Ok(unsafe { device.create_descriptor_set_layout(&info, None) }?)
    }
}

/// 多份布局一起挤一个 pool 时的合并消耗：`(声明, 集数)` 列表逐项累加。
pub(crate) fn merged_pool_sizes(
    items: &[(&'static SetLayoutDesc, u32)],
) -> Vec<vk::DescriptorPoolSize> {
    let mut out = Vec::new();
    for (desc, set_count) in items {
        desc.add_pool_sizes(&mut out, *set_count);
    }
    out
}
