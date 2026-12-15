//! 描述符池与描述符集统一分配助手：按 `(SetLayoutDesc, vk::DescriptorSetLayout, 集数)`
//! 列表自动推导池容量与 `UPDATE_AFTER_BIND` 旗标，分配失败时自动销毁已建池，零泄漏。

use ash::{vk, Device};

use crate::common::error::{Result, VulkanError};

use super::set_layout::{merged_pool_sizes, SetLayoutDesc};

fn validate_pool_specs(
    specs: &[(&'static SetLayoutDesc, vk::DescriptorSetLayout, u32)],
) -> Result<u32> {
    if specs.is_empty() {
        return Err(VulkanError::Init("描述符池分配规格列表不能为空".to_owned()));
    }
    let mut total_sets = 0u32;
    for &(desc, layout, count) in specs {
        if count == 0 {
            return Err(VulkanError::Init(format!(
                "描述符集布局 {} 分配数量不得为 0",
                desc.name
            )));
        }
        if layout == vk::DescriptorSetLayout::null() {
            return Err(VulkanError::Init(format!(
                "描述符集布局 {} 句柄为空",
                desc.name
            )));
        }
        total_sets = total_sets
            .checked_add(count)
            .ok_or_else(|| VulkanError::Init("描述符集总数溢出 u32".to_owned()))?;
    }
    Ok(total_sets)
}

/// 按多组 `(声明, 布局句柄, 数量)` 创建单个描述符池并按序分配全部描述符集；
/// 分配失败当场销毁池。返回 `(pool, sets)`，其中 `sets` 按 `specs` 顺序紧密拼接。
///
/// # Safety
/// 每个 `vk::DescriptorSetLayout` 须有效且与对应 `SetLayoutDesc` 匹配。
///
/// # Errors
/// 规格非法、池创建失败或描述符集分配失败。
pub(crate) unsafe fn allocate_descriptor_sets_with_pool(
    device: &Device,
    specs: &[(&'static SetLayoutDesc, vk::DescriptorSetLayout, u32)],
) -> Result<(vk::DescriptorPool, Vec<vk::DescriptorSet>)> {
    let total_sets = validate_pool_specs(specs)?;
    let size_inputs: Vec<(&'static SetLayoutDesc, u32)> =
        specs.iter().map(|&(desc, _, count)| (desc, count)).collect();
    let pool_sizes = merged_pool_sizes(&size_inputs);
    let mut pool_flags = vk::DescriptorPoolCreateFlags::empty();
    if specs.iter().any(|&(desc, _, _)| desc.needs_uab_pool()) {
        pool_flags |= vk::DescriptorPoolCreateFlags::UPDATE_AFTER_BIND;
    }
    let pool = unsafe {
        device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .flags(pool_flags)
                .max_sets(total_sets)
                .pool_sizes(&pool_sizes),
            None,
        )
    }?;
    let mut layouts = Vec::with_capacity(total_sets as usize);
    for &(_, layout, count) in specs {
        layouts.extend(std::iter::repeat_n(layout, count as usize));
    }
    let sets = match unsafe {
        device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(pool)
                .set_layouts(&layouts),
        )
    } {
        Ok(sets) => sets,
        Err(e) => {
            unsafe { device.destroy_descriptor_pool(pool, None) };
            return Err(e.into());
        }
    };
    Ok((pool, sets))
}

#[cfg(test)]
mod tests {
    use ash::vk::Handle;

    use super::*;
    use crate::render::core::binding::set_layout::{BindingDesc, DescKind};

    static TEST_DESC: SetLayoutDesc = SetLayoutDesc::new(
        "test_pool_desc",
        &[BindingDesc::new(
            0,
            DescKind::UniformBuffer,
            vk::ShaderStageFlags::ALL,
        )],
    );

    #[test]
    fn pool_specs_validate_counts_and_null_layouts() {
        let valid = vk::DescriptorSetLayout::from_raw(1);
        assert!(validate_pool_specs(&[]).is_err());
        assert!(validate_pool_specs(&[(&TEST_DESC, valid, 0)]).is_err());
        assert!(validate_pool_specs(&[(&TEST_DESC, vk::DescriptorSetLayout::null(), 2)]).is_err());
        assert_eq!(
            validate_pool_specs(&[(&TEST_DESC, valid, 2), (&TEST_DESC, valid, 3)]).unwrap(),
            5
        );
    }
}
