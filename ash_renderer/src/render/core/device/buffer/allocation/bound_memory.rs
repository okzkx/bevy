//! 构造期"分配 + 绑定"公共件：取 requirements → 按契约选内存类型 → 恰量分配 →
//! 偏移 0 绑定；绑定失败先在函数内回收 memory 再报错，调用方只回收 image / buffer
//! 本身。
//!
//! 只管构造期回滚：建成后的销毁仍归各持有类型的 `Drop`，这里不提供 guard。

use ash::{vk, Device};

use super::buffer_role::BufferRole;
use super::memory_contract::MemoryContract;
use crate::common::error::Result;

/// 一块已分配到 image / buffer 上的 dedicated 显存。纯数据、不带 `Drop`：回收仍由
/// 调用方（或持有它的类型）负责。`memory_type` / `size` / `alignment` 取自分配时的
/// 选型与 requirements，供日志与记账直接复用，不必再查一遍。
pub struct BoundMemory {
    pub memory: vk::DeviceMemory,
    pub memory_type: u32,
    /// `requirements.size`：实际分配字节数，可能大于创建时请求的 size。
    pub size: u64,
    /// `requirements.alignment`。
    pub alignment: u64,
}

/// 给刚创建的 image 分配 DEVICE_LOCAL 显存并偏移 0 绑定。
///
/// # Errors
/// 没有可用内存类型、分配失败或绑定失败时返回错误；**绑定失败时 memory 已在本函数
/// 内释放**，调用方只需回收 image。
pub fn create_bound_image_memory(
    device: &Device,
    contract: &MemoryContract,
    image: vk::Image,
) -> Result<BoundMemory> {
    unsafe {
        let reqs = device.get_image_memory_requirements(image);
        let memory_type = contract.find_type(
            reqs.memory_type_bits,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
            vk::MemoryPropertyFlags::empty(),
        )?;
        let memory = device.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(reqs.size)
                .memory_type_index(memory_type),
            None,
        )?;
        device
            .bind_image_memory(image, memory, 0)
            .inspect_err(|_| device.free_memory(memory, None))?;
        Ok(BoundMemory {
            memory,
            memory_type,
            size: reqs.size,
            alignment: reqs.alignment,
        })
    }
}

/// 按角色规格给刚创建的 buffer 分配显存并偏移 0 绑定。BDA 角色的分配必须链
/// `VkMemoryAllocateFlagsInfo{DEVICE_ADDRESS}`（VUID-03339），是否链由角色的 usage
/// 推导，不另立字段。映射与 `map_memory` 失败回收仍归调用方：映射属于 buffer 的持有
/// 期，不与分配混在一起。
///
/// # Errors
/// 没有可用内存类型、分配失败或绑定失败时返回错误；**绑定失败时 memory 已在本函数
/// 内释放**，调用方只需回收 buffer。
pub fn create_bound_buffer_memory(
    device: &Device,
    contract: &MemoryContract,
    role: BufferRole,
    buffer: vk::Buffer,
) -> Result<BoundMemory> {
    unsafe {
        let reqs = device.get_buffer_memory_requirements(buffer);
        let spec = role.spec();
        let memory_type =
            contract.find_type(reqs.memory_type_bits, spec.required, spec.preferred)?;
        let mut address_flags =
            vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let mut allocate_info = vk::MemoryAllocateInfo::default()
            .allocation_size(reqs.size)
            .memory_type_index(memory_type);
        if spec
            .usage
            .contains(vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS)
        {
            allocate_info = allocate_info.push_next(&mut address_flags);
        }
        let memory = device.allocate_memory(&allocate_info, None)?;
        device
            .bind_buffer_memory(buffer, memory, 0)
            .inspect_err(|_| device.free_memory(memory, None))?;
        Ok(BoundMemory {
            memory,
            memory_type,
            size: reqs.size,
            alignment: reqs.alignment,
        })
    }
}
