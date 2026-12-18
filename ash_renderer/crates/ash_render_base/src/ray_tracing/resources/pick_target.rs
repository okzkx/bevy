//! 单射线场景拾取输出目标（按需懒分配，分辨率无关）：托管 [`RAY_PICK_SET_DESC`] 布局与
//! 1 块 32B 宿主可读结果缓冲。未发生点选前零显存分配，首次点击后按需建出并复用，窗口 resize 零开销。

use ash::{vk, Device};
use bevy::log::debug;

use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::binding::descriptor_pool::allocate_descriptor_sets_with_pool;
use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
use ash_render_core::core::binding::set_layout::{DescSet, SetLayout};
use ash_render_core::core::device::buffer::{BufferRole, GpuBuffer};
use ash_render_core::core::device::context::Context;

use super::pipelines::RAY_PICK_SET_DESC;

/// 拾取输出缓冲字节数：8 × u32（hit / instance_slot / primitive / t / wx / wy / wz / front_face）。
pub const RAY_PICK_RESULT_SIZE: u64 = 32;

struct RayPickAllocation {
    device: Device,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    result: GpuBuffer,
}

impl RayPickAllocation {
    fn new(ctx: &Context, layout: vk::DescriptorSetLayout) -> Result<Self> {
        let result = GpuBuffer::create(
            &ctx.device,
            ctx.memory_contract(),
            RAY_PICK_RESULT_SIZE,
            BufferRole::Storage,
        )?;
        let (pool, sets) = unsafe {
            allocate_descriptor_sets_with_pool(
                &ctx.device,
                &[(&RAY_PICK_SET_DESC, layout, 1)],
            )
        }?;
        let alloc = Self {
            device: ctx.device.clone(),
            pool,
            set: sets[0],
            result,
        };
        let mut writer = DescriptorWriter::new(&RAY_PICK_SET_DESC, alloc.set);
        writer.buffer(0, alloc.result.buffer(), 0, RAY_PICK_RESULT_SIZE);
        writer.submit(&alloc.device)?;
        debug!("单射线场景拾取输出缓冲懒分配完成: {RAY_PICK_RESULT_SIZE}B HOST_VISIBLE storage");
        Ok(alloc)
    }
}

impl Drop for RayPickAllocation {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
        }
    }
}

/// 单射线拾取输出目标：启动期只建描述符集布局，首次点选时才懒分配 32B 结果缓冲。
pub struct RayPickTarget {
    device: Device,
    layout: vk::DescriptorSetLayout,
    allocation: Option<RayPickAllocation>,
}

impl RayPickTarget {
    /// 启动期仅建布局，零显存分配。
    ///
    /// # Errors
    /// 描述符集布局创建失败。
    pub fn new(ctx: &Context) -> Result<Self> {
        let layout = RAY_PICK_SET_DESC.create(&ctx.device)?;
        Ok(Self {
            device: ctx.device.clone(),
            layout,
            allocation: None,
        })
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        SetLayout::new(&RAY_PICK_SET_DESC, self.layout)
    }

    /// 首次点选时懒分配 32B 结果缓冲与描述符集，并返回 `(DescSet, &mut GpuBuffer)`。
    ///
    /// # Errors
    /// 缓冲分配、描述符集分配或写入失败。
    pub fn ensure_allocated(&mut self, ctx: &Context) -> Result<(DescSet, &mut GpuBuffer)> {
        if self.allocation.is_none() {
            self.allocation = Some(RayPickAllocation::new(ctx, self.layout)?);
        }
        let alloc = self
            .allocation
            .as_mut()
            .ok_or_else(|| VulkanError::Init("单射线拾取输出缓冲分配状态异常".to_owned()))?;
        Ok((DescSet::new(&RAY_PICK_SET_DESC, alloc.set), &mut alloc.result))
    }
}

impl Drop for RayPickTarget {
    fn drop(&mut self) {
        self.allocation = None;
        unsafe {
            self.device.destroy_descriptor_set_layout(self.layout, None);
        }
    }
}
