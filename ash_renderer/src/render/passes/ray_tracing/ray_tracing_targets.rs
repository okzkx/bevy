use ash::{vk, Device};
use bevy::log::{debug, info};

use crate::common::error::Result;
use crate::render::core::binding::descriptor_writer::DescriptorWriter;
use crate::render::core::binding::set_layout::{DescSet, SetLayout};
use crate::render::core::device::buffer::{BufferHandle, BufferRole, FrameRings, GpuBuffer};
use crate::render::core::target::color::ColorTarget;
use crate::render::resident::assets::mesh_pool::MeshPool;
use crate::render::{Context, HDR_FORMAT, MAX_FRAMES_IN_FLIGHT};

use super::ray_tracing_pipelines::RAY_TRACING_SET_DESC;

/// 统计缓冲字节数（两个 u32：射线数、命中数）。
pub const RAY_TRACING_STATS_SIZE: u64 = 8;

/// 调试图 + 统计缓冲 + 光线求交描述符集（resize 级；尺寸随 swapchain 重建）。
#[derive(bevy::prelude::Resource)]
pub struct RayTracingTargets {
    device: Device,
    layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    images: Vec<ColorTarget>,
    stats: FrameRings,
    extent: vk::Extent2D,
    /// 上次写进描述符的 (顶点池, 索引池, TLAS[0], TLAS[1])：句柄变了才重写。
    bound: Option<(
        BufferHandle,
        BufferHandle,
        vk::AccelerationStructureKHR,
        vk::AccelerationStructureKHR,
    )>,
    /// 上一帧的实例数（TLAS 构建条数；BRP ray_tracing_stats 读数）。
    last_instances: u32,
}

impl RayTracingTargets {
    /// 建空壳（描述符集按布局分配，但先不写）：写集要等 TLAS 与网格池句柄齐备。
    ///
    /// # Errors
    /// 布局/池/集创建失败或调试图创建失败。
    pub fn new(ctx: &Context, extent: vk::Extent2D) -> Result<Self> {
        let layout = RAY_TRACING_SET_DESC.create(&ctx.device)?;
        let pool_sizes = RAY_TRACING_SET_DESC.pool_sizes_vec(MAX_FRAMES_IN_FLIGHT as u32);
        let pool = unsafe {
            ctx.device
                .create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(MAX_FRAMES_IN_FLIGHT as u32)
                        .pool_sizes(&pool_sizes),
                    None,
                )
                .inspect_err(|_| ctx.device.destroy_descriptor_set_layout(layout, None))?
        };
        let sets = match unsafe {
            ctx.device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(&[layout; MAX_FRAMES_IN_FLIGHT]),
            )
        } {
            Ok(sets) => sets,
            Err(e) => {
                unsafe {
                    ctx.device.destroy_descriptor_pool(pool, None);
                    ctx.device.destroy_descriptor_set_layout(layout, None);
                }
                return Err(e.into());
            }
        };
        let this = Self {
            device: ctx.device.clone(),
            layout,
            pool,
            sets,
            images: Self::build_images(ctx, extent)?,
            stats: FrameRings::new(
                &ctx.device,
                ctx.memory_contract(),
                RAY_TRACING_STATS_SIZE,
                BufferRole::Storage,
            )?,
            extent,
            bound: None,
            last_instances: 0,
        };
        info!(
            "光线求交调试图就绪: {}×{} RGBA16F storage ×{MAX_FRAMES_IN_FLIGHT} 帧槽 + 统计缓冲 {RAY_TRACING_STATS_SIZE}B/槽",
            extent.width, extent.height
        );
        Ok(this)
    }

    /// 调试图与统计缓冲重建（resize 链调用；幂等——尺寸没变直接返回）。销毁旧资源前
    /// 自带 device_wait_idle（在飞帧不会再引用旧图/旧集）。
    ///
    /// # Errors
    /// 等待排空或调试图创建失败。
    pub fn rebuild(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        if extent == self.extent && !self.images.is_empty() {
            return Ok(());
        }
        unsafe { ctx.device.device_wait_idle() }?;
        self.bound = None;
        self.images = Self::build_images(ctx, extent)?;
        self.stats = FrameRings::new(
            &self.device,
            ctx.memory_contract(),
            RAY_TRACING_STATS_SIZE,
            BufferRole::Storage,
        )?;
        self.extent = extent;
        debug!(
            "光线求交调试图随 swapchain 重建: {}×{} RGBA16F storage ×{MAX_FRAMES_IN_FLIGHT} 帧槽 + 统计缓冲 {RAY_TRACING_STATS_SIZE}B/槽",
            extent.width, extent.height
        );
        Ok(())
    }

    /// 每帧槽一张调试图（尺寸相关）。
    fn build_images(ctx: &Context, extent: vk::Extent2D) -> Result<Vec<ColorTarget>> {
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

    /// 句柄齐备时写 光线求交描述符集（全部 binding 一次写完）；任一句柄变化才重写。
    /// 返回是否已就绪（false = 网格池还没建，本帧跳过 光线求交录制）。
    ///
    /// # Errors
    /// 描述符写入校验失败（声明/覆盖不完备）。
    pub fn ensure_bindings(
        &mut self,
        tlas: [vk::AccelerationStructureKHR; MAX_FRAMES_IN_FLIGHT],
        pool: &MeshPool,
    ) -> Result<bool> {
        let (Some(vertex), Some(index)) = (pool.vertex_buffer_info(), pool.index_buffer_info())
        else {
            return Ok(false);
        };
        let key = (vertex.0, index.0, tlas[0], tlas[1]);
        if self.bound == Some(key) {
            return Ok(true);
        }
        for (frame, set) in self.sets.iter().enumerate() {
            let mut writer = DescriptorWriter::new(&RAY_TRACING_SET_DESC, *set);
            writer
                .acceleration_structure(0, tlas[frame])
                .buffer(1, vertex.0, 0, vertex.1)
                .buffer(2, index.0, 0, index.1)
                .image(3, self.images[frame].view(), vk::ImageLayout::GENERAL)
                .buffer(4, self.stats.raw(frame), 0, RAY_TRACING_STATS_SIZE);
            writer.submit(&self.device)?;
        }
        self.bound = Some(key);
        debug!(
            "光线求交描述符集写入: TLAS×{MAX_FRAMES_IN_FLIGHT} + 顶点池 {}B + 索引池 {}B（网格池/TLAS 句柄变化后重写）",
            vertex.1, index.1
        );
        Ok(true)
    }

    /// 第 `frame` 帧槽的 光线求交集。
    #[must_use]
    pub fn set(&self, frame: usize) -> DescSet {
        DescSet::new(&RAY_TRACING_SET_DESC, self.sets[frame])
    }

    /// set 布局（登记给管线组装）。
    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        SetLayout::new(&RAY_TRACING_SET_DESC, self.layout)
    }

    /// 第 `frame` 帧槽的调试图（`ray_tracing_dump` 读回）。
    #[must_use]
    pub(crate) fn debug_image(&self, frame: usize) -> &ColorTarget {
        &self.images[frame]
    }

    /// 描述符集是否已写过（`ensure_bindings` 成功过至少一次）。
    ///
    /// 首帧网格池/TLAS 未就绪时 `ensure_bindings` 返回 `false`、整段光线求交不录，
    /// 但 GI 段仍能拿到 `set(slot)` 的句柄——绑上去就是"从未更新过"的集，
    /// validation 会报 `descriptor ... has never been updated`（emerald 场景实测）。
    /// GI 侧必须先用这个判据确认，再决定要不要录自己那几段。
    #[must_use]
    pub fn bindings_ready(&self) -> bool {
        self.bound.is_some()
    }

    /// 第 `frame` 帧槽的统计缓冲（宿主清零 + BRP 读数）。
    pub fn stats_buffer(&mut self, frame: usize) -> &mut GpuBuffer {
        self.stats.slot_mut(frame)
    }

    pub fn extent(&self) -> vk::Extent2D {
        self.extent
    }

    /// 记下本帧 TLAS 实例数（BRP 读数）。
    pub fn note_instances(&mut self, instances: u32) {
        self.last_instances = instances;
    }

    /// 上一帧的 TLAS 实例数。
    #[must_use]
    pub fn last_instances(&self) -> u32 {
        self.last_instances
    }

    /// 宿主清零本帧统计（wait_for_slot 之后调，GPU 上一轮已用完本槽）。
    ///
    /// # Errors
    /// 写失败。
    pub fn clear_stats(&mut self, frame: usize) -> Result<()> {
        self.stats
            .slot_mut(frame)
            .write(0, &[0u8; RAY_TRACING_STATS_SIZE as usize])
    }
}

impl Drop for RayTracingTargets {
    fn drop(&mut self) {
        // 不等 GPU：退出时 teardown_vulkan 已先 device_wait_idle
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device.destroy_descriptor_set_layout(self.layout, None);
        }
    }
}
