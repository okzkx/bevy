//! 光追调试视图目标（按需懒分配）：托管 [`RAY_DEBUG_SET_DESC`] 布局、RGBA16F×2 调试图与
//! 8B 统计缓冲。默认 `debug = false` 状态下零显存分配、resize 零等待零重建；开启调试视图时
//! 懒分配，关闭时等在飞帧排空后立即归还显存。

use ash::{vk, Device};
use bevy::log::{debug, info};

use ash_render_core::error::Result;
use ash_render_core::core::binding::descriptor_pool::allocate_descriptor_sets_with_pool;
use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
use ash_render_core::core::binding::set_layout::{DescSet, SetLayout};
use ash_render_core::core::device::buffer::{BufferRole, FrameRings, GpuBuffer};
use ash_render_core::core::target::color::ColorTarget;
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use ash_render_core::core::target::color::HDR_FORMAT;

use super::pipelines::RAY_DEBUG_SET_DESC;

/// 统计缓冲字节数（两个 u32：射线数、命中数）。
pub const RAY_TRACING_STATS_SIZE: u64 = 8;

/// 纯状态机指令：刻画懒分配目标在 `sync_active` 下的动作（便于无设备单测生命周期）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DebugTargetAction {
    Noop,
    Allocate,
    ResizeImages,
    Release,
}

fn plan_debug_target_action(
    allocated_extent: Option<vk::Extent2D>,
    active: bool,
    extent: vk::Extent2D,
) -> DebugTargetAction {
    if !active {
        return if allocated_extent.is_some() {
            DebugTargetAction::Release
        } else {
            DebugTargetAction::Noop
        };
    }
    match allocated_extent {
        None => DebugTargetAction::Allocate,
        Some(cur) if cur != extent => DebugTargetAction::ResizeImages,
        Some(_) => DebugTargetAction::Noop,
    }
}

/// 调试图开启期间实际占用的 GPU 资源包（`Drop` 时自动归还池、图与统计缓冲）。
struct RayDebugAllocation {
    device: Device,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    images: Vec<ColorTarget>,
    stats: FrameRings,
    extent: vk::Extent2D,
    /// 最近一次已成功提交调试图 dispatch 的帧槽（确保 BRP 读数与回读不碰未写/已作废槽）。
    last_submitted_slot: Option<usize>,
}

impl RayDebugAllocation {
    fn new(ctx: &Context, layout: vk::DescriptorSetLayout, extent: vk::Extent2D) -> Result<Self> {
        let images = build_debug_images(ctx, extent)?;
        let stats = FrameRings::new(
            &ctx.device,
            ctx.memory_contract(),
            RAY_TRACING_STATS_SIZE,
            BufferRole::Storage,
        )?;
        let (pool, sets) = unsafe {
            allocate_descriptor_sets_with_pool(
                &ctx.device,
                &[(&RAY_DEBUG_SET_DESC, layout, MAX_FRAMES_IN_FLIGHT as u32)],
            )
        }?;
        // 先封装进 Self（Drop 拥有 pool），再写描述符：即使写集失败也不泄漏 pool。
        let alloc = Self {
            device: ctx.device.clone(),
            pool,
            sets,
            images,
            stats,
            extent,
            last_submitted_slot: None,
        };
        alloc.write_descriptors()?;
        info!(
            "光线求交调试图懒分配完成: {}×{} RGBA16F storage ×{MAX_FRAMES_IN_FLIGHT} 帧槽 + 统计缓冲 {RAY_TRACING_STATS_SIZE}B/槽",
            extent.width, extent.height
        );
        Ok(alloc)
    }

    fn write_descriptors(&self) -> Result<()> {
        for (frame, set) in self.sets.iter().enumerate() {
            let mut writer = DescriptorWriter::new(&RAY_DEBUG_SET_DESC, *set);
            writer
                .image(0, self.images[frame].view(), vk::ImageLayout::GENERAL)
                .buffer(1, self.stats.raw(frame), 0, RAY_TRACING_STATS_SIZE);
            writer.submit(&self.device)?;
        }
        Ok(())
    }

    /// 仅重建尺寸相关的调试图并更新描述符集，`stats` 缓冲保持不动。
    fn resize_images(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.images = build_debug_images(ctx, extent)?;
        self.extent = extent;
        self.last_submitted_slot = None;
        self.write_descriptors()?;
        debug!(
            "光线求交调试图随窗口尺寸重建: {}×{} RGBA16F storage ×{MAX_FRAMES_IN_FLIGHT} 帧槽（stats 复用）",
            extent.width, extent.height
        );
        Ok(())
    }
}

impl Drop for RayDebugAllocation {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
        }
    }
}

fn build_debug_images(ctx: &Context, extent: vk::Extent2D) -> Result<Vec<ColorTarget>> {
    let mut images = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT);
    for _ in 0..MAX_FRAMES_IN_FLIGHT {
        images.push(ColorTarget::new_storage(
            ctx,
            extent,
            HDR_FORMAT,
            "光线求交调试图",
        )?);
    }
    Ok(images)
}

/// 调试图容器：常驻 `RAY_DEBUG_SET_DESC` 布局（供 `RAY_DEBUG_PIPELINE` 稳定建管线），
/// 实际调试图与统计缓冲按需懒分配/释放。
pub struct RayDebugTargets {
    device: Device,
    layout: vk::DescriptorSetLayout,
    allocation: Option<RayDebugAllocation>,
    extent: vk::Extent2D,
}

impl RayDebugTargets {
    /// 启动期只建描述符集布局，零显存分配。
    ///
    /// # Errors
    /// 描述符集布局创建失败。
    pub fn new(ctx: &Context, extent: vk::Extent2D) -> Result<Self> {
        let layout = RAY_DEBUG_SET_DESC.create(&ctx.device)?;
        Ok(Self {
            device: ctx.device.clone(),
            layout,
            allocation: None,
            extent,
        })
    }

    /// 根据本帧是否启用调试视图同步资源状态（懒创建 / 尺寸对齐 / 释放归还显存）。
    ///
    /// # Errors
    /// 在飞帧等待、图像/缓冲分配或描述符写入失败。
    pub fn sync_active(
        &mut self,
        ctx: &Context,
        active: bool,
        extent: vk::Extent2D,
        wait: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        self.extent = extent;
        let allocated_extent = self.allocation.as_ref().map(|a| a.extent);
        match plan_debug_target_action(allocated_extent, active, extent) {
            DebugTargetAction::Noop => Ok(()),
            DebugTargetAction::Allocate => {
                if extent.width == 0 || extent.height == 0 {
                    return Ok(());
                }
                self.allocation = Some(RayDebugAllocation::new(ctx, self.layout, extent)?);
                Ok(())
            }
            DebugTargetAction::ResizeImages => {
                if extent.width == 0 || extent.height == 0 {
                    return Ok(());
                }
                wait()?;
                if let Some(alloc) = self.allocation.as_mut() {
                    alloc.resize_images(ctx, extent)?;
                }
                Ok(())
            }
            DebugTargetAction::Release => {
                wait()?;
                self.allocation = None;
                info!("光线求交调试图已关闭并释放 RGBA16F×{MAX_FRAMES_IN_FLIGHT} 调试显存");
                Ok(())
            }
        }
    }

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下按需重建已分配调试图（未分配零开销）。
    ///
    /// # Errors
    /// 图像重建失败。
    pub fn resize_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.extent = extent;
        let Some(alloc) = self.allocation.as_mut() else {
            return Ok(());
        };
        if alloc.extent == extent || extent.width == 0 || extent.height == 0 {
            return Ok(());
        }
        alloc.resize_images(ctx, extent)
    }

    /// 窗口 resize 回调：仅当调试图当前已分配且尺寸确实改变时才排空并重建图像（默认关闭态零开销）。
    ///
    /// # Errors
    /// 排空或图像重建失败。
    pub fn resize(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.extent = extent;
        let Some(alloc) = self.allocation.as_mut() else {
            return Ok(());
        };
        if alloc.extent == extent || extent.width == 0 || extent.height == 0 {
            return Ok(());
        }
        unsafe { ctx.device.device_wait_idle() }?;
        alloc.resize_images(ctx, extent)
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        SetLayout::new(&RAY_DEBUG_SET_DESC, self.layout)
    }

    #[must_use]
    pub fn is_allocated(&self) -> bool {
        self.allocation.is_some()
    }

    #[must_use]
    pub fn set(&self, frame: usize) -> Option<DescSet> {
        self.allocation
            .as_ref()
            .map(|a| DescSet::new(&RAY_DEBUG_SET_DESC, a.sets[frame]))
    }

    #[must_use]
    pub(crate) fn debug_image(&self, frame: usize) -> Option<&ColorTarget> {
        self.allocation.as_ref().map(|a| &a.images[frame])
    }

    pub fn extent(&self) -> vk::Extent2D {
        self.allocation.as_ref().map_or(self.extent, |a| a.extent)
    }

    /// 宿主清零本帧槽统计（须在 `wait_for_slot` 之后调用）。
    ///
    /// # Errors
    /// 缓冲写入失败。
    pub fn clear_stats(&mut self, frame: usize) -> Result<()> {
        let Some(alloc) = self.allocation.as_mut() else {
            return Ok(());
        };
        alloc
            .stats
            .slot_mut(frame)
            .write(0, &[0u8; RAY_TRACING_STATS_SIZE as usize])
    }

    /// 提交成功后记录最近一次实际录制了调试图的帧槽。
    pub fn mark_submitted(&mut self, frame: usize) {
        if let Some(alloc) = self.allocation.as_mut() {
            alloc.last_submitted_slot = Some(frame);
        }
    }

    #[must_use]
    pub fn last_submitted_slot(&self) -> Option<usize> {
        self.allocation.as_ref().and_then(|a| a.last_submitted_slot)
    }

    pub fn stats_buffer(&mut self, frame: usize) -> Option<&mut GpuBuffer> {
        self.allocation
            .as_mut()
            .map(|a| a.stats.slot_mut(frame))
    }
}

impl Drop for RayDebugTargets {
    fn drop(&mut self) {
        // 先释放 allocation（拆 pool / images / stats），再拆 layout。
        self.allocation = None;
        unsafe {
            self.device.destroy_descriptor_set_layout(self.layout, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use ash::vk;

    use super::{plan_debug_target_action, DebugTargetAction};

    #[test]
    fn lazy_debug_target_state_transitions_match_lifecycle() {
        let e1 = vk::Extent2D {
            width: 1600,
            height: 900,
        };
        let e2 = vk::Extent2D {
            width: 1920,
            height: 1080,
        };
        // 默认未开启：关闭态无论尺寸如何都零操作
        assert_eq!(plan_debug_target_action(None, false, e1), DebugTargetAction::Noop);
        assert_eq!(plan_debug_target_action(None, false, e2), DebugTargetAction::Noop);
        // 首次开启：触发懒分配
        assert_eq!(plan_debug_target_action(None, true, e1), DebugTargetAction::Allocate);
        // 已分配且尺寸一致：零操作
        assert_eq!(plan_debug_target_action(Some(e1), true, e1), DebugTargetAction::Noop);
        // 已分配且尺寸变更：仅重建图像
        assert_eq!(
            plan_debug_target_action(Some(e1), true, e2),
            DebugTargetAction::ResizeImages
        );
        // 关闭调试图：触发释放归还显存
        assert_eq!(plan_debug_target_action(Some(e2), false, e2), DebugTargetAction::Release);
    }
}
