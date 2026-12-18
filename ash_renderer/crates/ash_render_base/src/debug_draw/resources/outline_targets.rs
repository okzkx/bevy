//! 选中描边单通道剪影掩码目标（D5 首次选中懒分配）：
//! - 启动期仅创建 [`OUTLINE_MASK_SET_DESC`] 描述符集布局，零显存分配；
//! - 首次实际选中带网格实体时按当前窗口分辨率分配 `R8_UNORM × MAX_FRAMES_IN_FLIGHT` 掩码图；
//! - 窗口 resize 时仅当已分配才同步重建（未分配零开销）；退出随 `DebugDrawGpu` 析构安全释放。

use ash::{vk, Device};
use bevy::log::{debug, info};

use ash_render_core::error::Result;
use ash_render_core::core::binding::descriptor_pool::allocate_descriptor_sets_with_pool;
use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
use ash_render_core::core::binding::set_layout::{
    BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use ash_render_core::core::target::color::ColorTarget;

/// 剪影掩码图格式：单通道 8 位无符号归一化（0=背景，0.5=被挡，1.0=可见；1600×900 约 1.37 MiB/槽）。
pub const OUTLINE_MASK_FORMAT: vk::Format = vk::Format::R8_UNORM;

/// 剪影掩码采样描述符集（set 0 of `outline_composite`）：b0 单通道剪影图（`textureLoad` 直读，无需采样器）。
pub(crate) static OUTLINE_MASK_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "outline_mask",
    &[BindingDesc::new(
        0,
        DescKind::SampledImage,
        vk::ShaderStageFlags::FRAGMENT,
    )],
);

struct OutlineAllocation {
    device: Device,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    masks: Vec<ColorTarget>,
    extent: vk::Extent2D,
}

impl OutlineAllocation {
    fn new(ctx: &Context, layout: vk::DescriptorSetLayout, extent: vk::Extent2D) -> Result<Self> {
        let masks = build_mask_images(ctx, extent)?;
        let (pool, sets) = unsafe {
            allocate_descriptor_sets_with_pool(
                &ctx.device,
                &[(&OUTLINE_MASK_SET_DESC, layout, MAX_FRAMES_IN_FLIGHT as u32)],
            )
        }?;
        let alloc = Self {
            device: ctx.device.clone(),
            pool,
            sets,
            masks,
            extent,
        };
        alloc.write_descriptors()?;
        info!(
            "选中描边剪影掩码懒分配完成: {}×{} R8_UNORM ×{MAX_FRAMES_IN_FLIGHT} 帧槽（单槽 {:.2} MiB）",
            extent.width,
            extent.height,
            (u64::from(extent.width) * u64::from(extent.height)) as f64 / (1024.0 * 1024.0)
        );
        Ok(alloc)
    }

    fn write_descriptors(&self) -> Result<()> {
        for (slot, set) in self.sets.iter().enumerate() {
            let mut writer = DescriptorWriter::new(&OUTLINE_MASK_SET_DESC, *set);
            writer.image(
                0,
                self.masks[slot].view(),
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            );
            writer.submit(&self.device)?;
        }
        Ok(())
    }

    fn resize_images(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.masks = build_mask_images(ctx, extent)?;
        self.extent = extent;
        self.write_descriptors()?;
        debug!(
            "选中描边剪影掩码随窗口尺寸重建: {}×{} R8_UNORM ×{MAX_FRAMES_IN_FLIGHT}",
            extent.width, extent.height
        );
        Ok(())
    }
}

impl Drop for OutlineAllocation {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
        }
    }
}

fn build_mask_images(ctx: &Context, extent: vk::Extent2D) -> Result<Vec<ColorTarget>> {
    let mut masks = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT);
    for _ in 0..MAX_FRAMES_IN_FLIGHT {
        masks.push(ColorTarget::new(
            ctx,
            extent,
            OUTLINE_MASK_FORMAT,
            true,
            "选中描边剪影掩码",
        )?);
    }
    Ok(masks)
}

/// 选中描边掩码目标容器（布局常驻，显存按需懒分配）。
pub(crate) struct OutlineTargets {
    device: Device,
    layout: vk::DescriptorSetLayout,
    allocation: Option<OutlineAllocation>,
}

impl OutlineTargets {
    /// 启动期只建布局，零显存分配。
    pub(crate) fn new(ctx: &Context) -> Result<Self> {
        let layout = OUTLINE_MASK_SET_DESC.create(&ctx.device)?;
        Ok(Self {
            device: ctx.device.clone(),
            layout,
            allocation: None,
        })
    }

    #[must_use]
    pub(crate) fn set_layout(&self) -> SetLayout {
        SetLayout::new(&OUTLINE_MASK_SET_DESC, self.layout)
    }

    /// 首次选中需要画描边时按当前尺寸懒分配（若已分配且尺寸不符则按需对齐，需确保已排空）。
    pub(crate) fn ensure_allocated(
        &mut self,
        ctx: &Context,
        extent: vk::Extent2D,
    ) -> Result<Option<(vk::Image, vk::ImageView, DescSet)>> {
        if extent.width == 0 || extent.height == 0 {
            return Ok(None);
        }
        let need_alloc = self.allocation.is_none();
        if need_alloc {
            self.allocation = Some(OutlineAllocation::new(ctx, self.layout, extent)?);
        } else if let Some(alloc) = self.allocation.as_mut()
            && alloc.extent != extent
        {
            // 防御兜底：正常 resize 走 `resize_idle`，此处仅在罕见竞态下安全排空对齐。
            unsafe { ctx.device.device_wait_idle() }?;
            alloc.resize_images(ctx, extent)?;
        }
        Ok(self.allocation.as_ref().map(|alloc| {
            // 返回槽 0 占位；实际按调用方 slot 索引走 `slot_handles`
            (
                alloc.masks[0].image(),
                alloc.masks[0].view(),
                DescSet::new(&OUTLINE_MASK_SET_DESC, alloc.sets[0]),
            )
        }))
    }

    /// 取指定帧槽的 `(image, view, set)`（调用前须 `ensure_allocated`）。
    #[must_use]
    pub(crate) fn slot_handles(&self, slot: usize) -> Option<(vk::Image, vk::ImageView, DescSet)> {
        self.allocation.as_ref().map(|alloc| {
            (
                alloc.masks[slot].image(),
                alloc.masks[slot].view(),
                DescSet::new(&OUTLINE_MASK_SET_DESC, alloc.sets[slot]),
            )
        })
    }

    /// 窗口 resize 回调（调用方已 `device_wait_idle`）：未分配零开销，已分配同步重建。
    pub(crate) fn resize_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        let Some(alloc) = self.allocation.as_mut() else {
            return Ok(());
        };
        if alloc.extent == extent || extent.width == 0 || extent.height == 0 {
            return Ok(());
        }
        alloc.resize_images(ctx, extent)
    }

    /// 当前实占显存字节数（未分配恒为 0；单通道 1B/px × 帧槽数）。
    #[must_use]
    pub(crate) fn gpu_bytes(&self) -> u64 {
        self.allocation.as_ref().map_or(0, |a| {
            u64::from(a.extent.width) * u64::from(a.extent.height) * MAX_FRAMES_IN_FLIGHT as u64
        })
    }
}

impl Drop for OutlineTargets {
    fn drop(&mut self) {
        self.allocation = None;
        unsafe {
            self.device.destroy_descriptor_set_layout(self.layout, None);
        }
    }
}
