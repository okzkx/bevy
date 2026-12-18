//! 求交器宿主入口：聚合 BLAS 注册表、每帧 TLAS 与加速结构属性快照。
//!
//! 硬件加速结构类型封装在 `passes::ray_tracing::resources` 内部；上传链通过 [`RayScene`]
//! 维护 BLAS 排建/退场/停尸房排空，录制层通过 [`RayScene::split`] 借出 BLAS/TLAS 录命令。

use ash::vk;
use bevy::asset::AssetId;
use bevy::mesh::Mesh;

use ash_render_core::error::Result;
use ash_render_core::core::device::buffer::BufferHandle;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::device::ray_tracing_support::RayTracingProperties;
use ash_render_core::resident::assets::mesh_pool::MeshSlot;

use super::blas_registry::BlasRegistry;
use super::tlas::TlasFrame;

/// 求交器宿主入口：BLAS 注册表 + 每帧 TLAS + 加速结构属性快照。
pub struct RayScene {
    properties: RayTracingProperties,
    blas: BlasRegistry,
    tlas: TlasFrame,
}

/// BRP `ray_tracing_stats` 返回的加速结构统计读数。
#[derive(Clone, Copy, Debug, Default)]
pub struct RaySceneStats {
    pub blas_count: usize,
    pub blas_pending: usize,
    pub blas_bytes: u64,
    /// 每帧槽 TLAS 的实例容量上界。
    pub tlas_capacity: u32,
    pub tlas_bytes: u64,
    pub blas_generation: u64,
}

impl RayScene {
    /// 设备支持光线求交时建加速结构容器（初始容量 TLAS + 空 BLAS 表），否则返回 `Ok(None)`。
    ///
    /// # Errors
    /// 属性缺席（能力门通过但属性为空，状态矛盾）或 TLAS 初始创建失败。
    pub fn new(ctx: &Context) -> Result<Option<Self>> {
        if !ctx.ray_tracing_support().enabled() {
            return Ok(None);
        }
        let Some(properties) = ctx.ray_tracing_properties() else {
            return Err(ash_render_core::error::VulkanError::Contract(
                "光线求交能力门已开但加速结构属性缺席——建设备时查询链断裂".into(),
            ));
        };
        let accel = ash::khr::acceleration_structure::Device::new(&ctx.instance, &ctx.device);
        let tlas = TlasFrame::new(ctx, &accel, properties)?;
        let blas = BlasRegistry::new(&ctx.device, &accel);
        Ok(Some(Self {
            properties,
            blas,
            tlas,
        }))
    }

    /// 排建一份 BLAS（幂等）。构建输入是 `MeshPool` 的区间，地址在录制期现取。
    ///
    /// # Errors
    /// 见 [`BlasRegistry::ensure_build`]。
    pub fn ensure_blas(
        &mut self,
        ctx: &Context,
        id: AssetId<Mesh>,
        slot: &MeshSlot,
        vertex_buffer: BufferHandle,
        index_buffer: BufferHandle,
    ) -> Result<bool> {
        self.blas
            .ensure_build(ctx, self.properties, id, slot, vertex_buffer, index_buffer)
    }

    /// 排销毁一份 BLAS（资产退场/换内容，同步清理待建队列）。
    pub fn retire_blas(&mut self, id: AssetId<Mesh>) -> bool {
        self.blas.retire(id)
    }

    /// 停尸房排空（等在飞帧 + 拆 AS/scratch）。与上传链共用同一次等待点。
    ///
    /// # Errors
    /// `wait` 失败。
    pub fn drain(&mut self, wait: &mut dyn FnMut() -> Result<()>) -> Result<()> {
        self.blas.drain(wait)
    }

    /// 已建成 BLAS 地址（`None` = 未建/待建，地址表写 0）。
    #[must_use]
    pub fn blas_address(&self, id: AssetId<Mesh>) -> Option<vk::DeviceAddress> {
        self.blas.address(id)
    }

    /// 建成/销毁计数（地址表整表重写判据）。
    #[must_use]
    pub fn blas_generation(&self) -> u64 {
        self.blas.generation()
    }

    #[must_use]
    pub fn blas_pending_count(&self) -> usize {
        self.blas.pending_count()
    }

    #[must_use]
    pub fn tlas_generation(&self) -> u64 {
        self.tlas.generation()
    }

    /// 本帧 TLAS 容量保证（不够时等全部在飞帧后重建）。
    ///
    /// # Errors
    /// 重建失败。
    pub fn ensure_tlas_capacity(
        &mut self,
        ctx: &Context,
        needed: u32,
        wait: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        self.tlas
            .ensure_capacity(ctx, self.properties, needed, wait)
    }

    /// 第 `slot` 帧槽 TLAS 句柄（`RAY_SCENE_SET_DESC` b0 用）。
    #[must_use]
    pub fn tlas_handle(&self, slot: usize) -> vk::AccelerationStructureKHR {
        self.tlas.handle(slot)
    }

    /// 录制层按职责拆借：BLAS 注册表要 `&mut`（待建条目转正），TLAS 只读（录构建命令）。
    pub fn split(&mut self) -> (&mut BlasRegistry, &TlasFrame) {
        (&mut self.blas, &self.tlas)
    }

    #[must_use]
    pub fn stats(&self) -> RaySceneStats {
        RaySceneStats {
            blas_count: self.blas.count(),
            blas_pending: self.blas.pending_count(),
            blas_bytes: self.blas.bytes(),
            tlas_capacity: self.tlas.capacity(0),
            tlas_bytes: self.tlas.bytes(),
            blas_generation: self.blas.generation(),
        }
    }
}
