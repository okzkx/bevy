//! ② 段光线求交录制束：BLAS 待建命令 + TLAS 实例数组组装/构建 + 可选主射线调试图。
//!
//! 屏障口径：`tlas_build` 计算完成后不发多余 `ComputeReadWrite` 屏障（传 `Handoff::None`），
//! 统一由 [`TlasFrame::record_build`] 前置单道 `COMPUTE|AS_BUILD → AS_BUILD` 屏障同时收口
//! 同帧 BLAS 构建写与实例数组 compute 写。

use ash::{vk, Device};

use ash_common::bytes::put_u32s;
use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::device::barrier::ImageBarrier;
use ash_render_core::core::record::compute::ComputeHandles;

use super::super::resources::{
    BlasRegistry, RayScene, TlasBuildMode, TlasFrame, RAY_DEBUG_PUSH_SIZE, TLAS_BUILD_PUSH_SIZE,
};

/// TLAS 构建 dispatch 的录制输入。
#[derive(Clone, Copy)]
pub struct TlasBuildDraw {
    pub pass: ComputeHandles,
    /// 8B push：在场行数 + MASK 透光开关。
    pub push: [u8; TLAS_BUILD_PUSH_SIZE as usize],
    /// dispatch 组数 = ceil(在场行数 / 64)。
    pub groups: u32,
    /// 实例数组的设备地址（`InstanceTable` 现取）。
    pub instance_buffer_address: vk::DeviceAddress,
    pub instance_count: u32,
    /// 全量重建或动态实例原地 refit 更新。
    pub mode: TlasBuildMode,
}

/// 调试图 dispatch 的录制输入。
#[derive(Clone, Copy)]
pub struct RayDebugDraw {
    pub pass: ComputeHandles,
    /// 16B push：width / height / view / pad。
    pub push: [u8; RAY_DEBUG_PUSH_SIZE as usize],
    /// dispatch 组数 = ceil(像素数 / 64)。
    pub groups: u32,
    /// 本帧槽的场景求交描述符集（`@group(2)`，`RAY_SCENE_SET_DESC`）。
    pub scene_set: DescSet,
    /// 本帧槽的调试目标描述符集（`@group(3)`，`RAY_DEBUG_SET_DESC`）。
    pub debug_set: DescSet,
    /// 本帧槽的调试图（写入前录 UNDEFINED→GENERAL 迁移）。
    pub image: vk::Image,
}

/// ② 段光线求交录制束：BLAS 待建命令 + TLAS 组装/构建 + 调试图 dispatch。
pub struct RayTracingFrameDraw<'a> {
    /// BLAS 注册表（录待建命令要 `&mut`：待建条目转正）。
    pub blas: &'a mut BlasRegistry,
    /// 本帧 TLAS（录构建命令）。
    pub tlas: &'a TlasFrame,
    /// 本帧网格池设备基址（顶点, 索引）：BLAS 构建输入地址 = 基址 + 槽内偏移。
    /// 池扩容迁移后地址会变，每帧现取（排建时存绝对地址会指向已销毁的 buffer）。
    pub blas_addresses: (vk::DeviceAddress, vk::DeviceAddress),
    /// TLAS 实例数组组装（在场行为 0 或静态帧复用时为 `None`）。
    pub tlas_build: Option<TlasBuildDraw>,
    /// 调试图（光线求交关/调试图关/空场时为 `None`）。
    pub debug: Option<RayDebugDraw>,
}

impl<'a> RayTracingFrameDraw<'a> {
    /// 从 [`RayScene`] 拆出录制所需的两个借：BLAS 表可变、TLAS 只读。
    #[must_use]
    pub fn new(
        scene: &'a mut RayScene,
        blas_addresses: (vk::DeviceAddress, vk::DeviceAddress),
        tlas_build: Option<TlasBuildDraw>,
        debug: Option<RayDebugDraw>,
    ) -> Self {
        let (blas, tlas) = scene.split();
        Self {
            blas,
            tlas,
            blas_addresses,
            tlas_build,
            debug,
        }
    }
}

impl RayTracingFrameDraw<'_> {
    /// 录 TLAS 段：BLAS 待建命令 → TLAS 实例组装 compute → 单道收口屏障 → TLAS 构建 → 后置屏障。
    pub(crate) fn record_tlas(
        &mut self,
        device: &Device,
        cb: vk::CommandBuffer,
        instance_set: DescSet,
        slot: usize,
    ) {
        self.blas
            .record_builds(cb, self.blas_addresses.0, self.blas_addresses.1);
        if let Some(build) = &self.tlas_build {
            // 无附加屏障：紧随其后的 tlas.record_build 前置屏障已同时覆盖
            // COMPUTE_SHADER|AS_BUILD → AS_BUILD，避免重复发两道计算屏障。
            unsafe {
                build
                    .pass
                    .record_no_barrier(device, cb, &[instance_set], &build.push, build.groups);
            }
            self.tlas.record_build(
                cb,
                slot,
                build.instance_buffer_address,
                build.instance_count,
                build.mode,
            );
        }
    }

    /// 录调试图段：布局迁移（UNDEFINED→GENERAL）→ 主射线 dispatch（绑定 set0..set3）。
    pub(crate) fn record_debug(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        instance_set: DescSet,
        frame_set: DescSet,
    ) {
        let Some(debug) = &self.debug else {
            return;
        };
        // 整张图每帧重写，旧内容不要：UNDEFINED 进场只需落在本槽上一轮 fence 之后。
        unsafe {
            ImageBarrier::transition(
                debug.image,
                vk::ImageAspectFlags::COLOR,
                (vk::ImageLayout::UNDEFINED, vk::ImageLayout::GENERAL),
                (
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                ),
                (vk::AccessFlags::empty(), vk::AccessFlags::SHADER_WRITE),
            )
            .record(device, cb);
            debug.pass.record_no_barrier(
                device,
                cb,
                &[instance_set, frame_set, debug.scene_set, debug.debug_set],
                &debug.push,
                debug.groups,
            );
        }
    }
}

/// 组一帧 TLAS 组装的 push 与组数（在场行数 0 = `None`）。
#[must_use]
pub fn tlas_build_draw(
    pass: ComputeHandles,
    instance_count: u32,
    instance_buffer_address: vk::DeviceAddress,
    mask_alpha_test: bool,
    mode: TlasBuildMode,
) -> Option<TlasBuildDraw> {
    if instance_count == 0 {
        return None;
    }
    let mut push = [0u8; TLAS_BUILD_PUSH_SIZE as usize];
    put_u32s(&mut push, 0, &[instance_count, u32::from(mask_alpha_test)]);
    Some(TlasBuildDraw {
        pass,
        push,
        groups: instance_count.div_ceil(64),
        instance_buffer_address,
        instance_count,
        mode,
    })
}

/// 组调试图的 push（width/height/view）与组数。
#[must_use]
pub fn ray_debug_draw(
    pass: ComputeHandles,
    scene_set: DescSet,
    debug_set: DescSet,
    image: vk::Image,
    extent: vk::Extent2D,
    view: u32,
) -> RayDebugDraw {
    let mut push = [0u8; RAY_DEBUG_PUSH_SIZE as usize];
    put_u32s(&mut push, 0, &[extent.width, extent.height, view, 0]);
    let pixels = u64::from(extent.width) * u64::from(extent.height);
    RayDebugDraw {
        pass,
        push,
        groups: pixels.div_ceil(64) as u32,
        scene_set,
        debug_set,
        image,
    }
}
