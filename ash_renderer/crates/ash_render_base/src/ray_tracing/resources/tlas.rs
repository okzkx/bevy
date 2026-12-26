//! 每帧 TLAS：按帧槽各一份 AS + 实例 buffer 的构建尺寸 + scratch。实例数组本体住在
//! `InstanceTable`（set2 b11，compute 每帧写），本模块只管加速结构对象与构建命令。
//!
//! 更新策略：静态帧跳过、纯变换原地 `UPDATE`、拓扑/材质/LOD/流送变更全量 `BUILD`；
//! 容量按在场 high-water 向上取整、不足时等全部在飞帧后重建。实例引用 0 合法（VUID-12281）。

use ash::{vk, Device};

use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::device::barrier::MemoryBarrierDesc;
use ash_render_core::core::device::buffer::{align_up, BufferRole, GpuBuffer};
use ash_render_core::core::device::context::Context;
use ash_render_core::core::device::context::MAX_FRAMES_IN_FLIGHT;
use ash_render_core::core::device::ray_tracing_support::RayTracingProperties;

/// 首建容量：即使空场景也要给光线求交描述符集一个合法 TLAS 句柄（0 实例的 AS 不合法）。
const INITIAL_CAPACITY: u32 = 1024;

/// 保护单条刚建成的 TLAS 句柄，构造中途失败时确保先拆 AS 再释放 storage。
struct AsGuard<'a> {
    accel: &'a ash::khr::acceleration_structure::Device,
    handle: vk::AccelerationStructureKHR,
}

impl<'a> AsGuard<'a> {
    fn new(
        accel: &'a ash::khr::acceleration_structure::Device,
        handle: vk::AccelerationStructureKHR,
    ) -> Self {
        Self { accel, handle }
    }

    fn take(mut self) -> vk::AccelerationStructureKHR {
        let handle = self.handle;
        self.handle = vk::AccelerationStructureKHR::null();
        handle
    }
}

impl Drop for AsGuard<'_> {
    fn drop(&mut self) {
        if self.handle != vk::AccelerationStructureKHR::null() {
            unsafe { self.accel.destroy_acceleration_structure(self.handle, None) };
        }
    }
}

/// 保护 `ensure_capacity` 批量新建的槽位列表：若第 `k` 槽建失败，先拆前 `k` 槽的 AS 再放 buffer。
struct FreshSlotsGuard<'a> {
    accel: &'a ash::khr::acceleration_structure::Device,
    slots: Vec<TlasSlot>,
}

impl<'a> FreshSlotsGuard<'a> {
    fn new(accel: &'a ash::khr::acceleration_structure::Device, cap: usize) -> Self {
        Self {
            accel,
            slots: Vec::with_capacity(cap),
        }
    }

    fn take(mut self) -> Vec<TlasSlot> {
        std::mem::take(&mut self.slots)
    }
}

impl Drop for FreshSlotsGuard<'_> {
    fn drop(&mut self) {
        for slot in self.slots.drain(..) {
            unsafe { self.accel.destroy_acceleration_structure(slot.as_, None) };
            drop(slot.storage);
            drop(slot.scratch);
        }
    }
}

struct TlasSlot {
    as_: vk::AccelerationStructureKHR,
    /// AS 引用这块内存（保活）。
    storage: GpuBuffer,
    scratch: GpuBuffer,
    scratch_address: vk::DeviceAddress,
    /// 可容纳的实例数上界。
    capacity: u32,
}

/// 每帧槽一份 TLAS。
pub struct TlasFrame {
    device: Device,
    accel: ash::khr::acceleration_structure::Device,
    slots: Vec<TlasSlot>,
    /// 容量扩容重造后递增，触发两帧槽强制重建。
    generation: u64,
}

/// TLAS 构建模式：全量重建或动态实例原地 refit 更新。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TlasBuildMode {
    Build,
    Update,
}

const TLAS_BUILD_FLAGS: vk::BuildAccelerationStructureFlagsKHR =
    vk::BuildAccelerationStructureFlagsKHR::from_raw(
        vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE.as_raw()
            | vk::BuildAccelerationStructureFlagsKHR::ALLOW_UPDATE.as_raw(),
    );

impl TlasFrame {
    /// 建初始容量（[`INITIAL_CAPACITY`]）的 TLAS 对象，每帧槽一份。
    ///
    /// # Errors
    /// 尺寸查询、storage/scratch 分配或 AS 创建失败。
    pub(crate) fn new(
        ctx: &Context,
        accel: &ash::khr::acceleration_structure::Device,
        properties: RayTracingProperties,
    ) -> Result<Self> {
        let mut this = Self {
            device: ctx.device.clone(),
            accel: accel.clone(),
            slots: Vec::with_capacity(MAX_FRAMES_IN_FLIGHT),
            generation: 0,
        };
        for _ in 0..MAX_FRAMES_IN_FLIGHT {
            let slot = this.create_slot(ctx, properties, INITIAL_CAPACITY)?;
            this.slots.push(slot);
        }
        Ok(this)
    }

    /// 建一份容量 `capacity` 的 TLAS（storage + scratch + AS 对象）。
    fn create_slot(
        &self,
        ctx: &Context,
        properties: RayTracingProperties,
        capacity: u32,
    ) -> Result<TlasSlot> {
        let instances = vk::AccelerationStructureGeometryInstancesDataKHR::default()
            .array_of_pointers(false)
            .data(vk::DeviceOrHostAddressConstKHR { device_address: 0 });
        let geometry = vk::AccelerationStructureGeometryKHR::default()
            .geometry_type(vk::GeometryTypeKHR::INSTANCES)
            .geometry(vk::AccelerationStructureGeometryDataKHR { instances });
        let build_info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
            .ty(vk::AccelerationStructureTypeKHR::TOP_LEVEL)
            .flags(TLAS_BUILD_FLAGS)
            .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
            .geometries(std::slice::from_ref(&geometry));
        let mut sizes = vk::AccelerationStructureBuildSizesInfoKHR::default();
        unsafe {
            self.accel.get_acceleration_structure_build_sizes(
                vk::AccelerationStructureBuildTypeKHR::DEVICE,
                &build_info,
                &[capacity],
                &mut sizes,
            );
        }
        if sizes.acceleration_structure_size == 0 || sizes.build_scratch_size == 0 {
            return Err(VulkanError::Contract(format!(
                "TLAS 构建尺寸为 0（容量 {capacity} 实例）——设备属性异常"
            )));
        }
        // storage 先于 as_guard 声明：失败时按逆序先拆 AS 再释放 storage。
        let storage = GpuBuffer::create(
            &self.device,
            ctx.memory_contract(),
            sizes.acceleration_structure_size,
            BufferRole::AccelerationStructureStorage,
        )?;
        let as_guard = AsGuard::new(
            &self.accel,
            unsafe {
                self.accel.create_acceleration_structure(
                    &vk::AccelerationStructureCreateInfoKHR::default()
                        .buffer(storage.buffer().raw())
                        .offset(0)
                        .size(sizes.acceleration_structure_size)
                        .ty(vk::AccelerationStructureTypeKHR::TOP_LEVEL),
                    None,
                )
            }
            .map_err(|e| VulkanError::Init(format!("创建 TLAS 对象失败: {e}")))?,
        );
        let scratch_align =
            u64::from(properties.min_acceleration_structure_scratch_offset_alignment).max(1);
        let scratch_needed = sizes.build_scratch_size.max(sizes.update_scratch_size);
        let scratch = GpuBuffer::create(
            &self.device,
            ctx.memory_contract(),
            scratch_needed + scratch_align,
            BufferRole::AccelerationStructureScratch,
        )?;
        // Safety：scratch 为 AccelerationStructureScratch（带 BDA 用途）且刚分配存活。
        let base = unsafe { ctx.buffer_address(scratch.buffer()) };
        let scratch_address = align_up(base, scratch_align) as vk::DeviceAddress;
        if scratch_address - base + scratch_needed > scratch.allocation_size() {
            return Err(VulkanError::Contract(
                "TLAS scratch 对齐窗口越界（分配大小不足）".into(),
            ));
        }
        Ok(TlasSlot {
            as_: as_guard.take(),
            storage,
            scratch,
            scratch_address,
            capacity,
        })
    }

    /// 容量保证：本帧实例数超出现容量时，等全部在飞帧后按新容量重建**每个帧槽**的
    /// TLAS（两帧槽各自 build/读，一帧的改写不能掀翻另一帧正在读的结构）。
    ///
    /// # Errors
    /// 重建失败（旧结构保持不变，半建新槽自动回收，零 AS 句柄泄漏）。
    pub(crate) fn ensure_capacity(
        &mut self,
        ctx: &Context,
        properties: RayTracingProperties,
        needed: u32,
        wait: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        if needed == 0 || self.slots.iter().all(|s| s.capacity >= needed) {
            return Ok(());
        }
        let capacity = next_capacity(needed);
        wait()?;
        // 先全部建好再换：任一槽失败时 FreshSlotsGuard 自动销毁已建新槽的 AS + storage。
        let mut fresh_guard = FreshSlotsGuard::new(&self.accel, self.slots.len());
        for _ in 0..self.slots.len() {
            fresh_guard
                .slots
                .push(self.create_slot(ctx, properties, capacity)?);
        }
        let fresh = fresh_guard.take();
        for (slot, new_slot) in self.slots.iter_mut().zip(fresh) {
            let old = std::mem::replace(slot, new_slot);
            // 先销毁 AS 再释放它引用的 buffer
            unsafe { self.accel.destroy_acceleration_structure(old.as_, None) };
            drop(old.storage);
            drop(old.scratch);
        }
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }

    #[must_use]
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// 第 `slot` 帧槽的 TLAS 句柄（`RAY_SCENE_SET_DESC` b0）。
    #[must_use]
    pub(crate) fn handle(&self, slot: usize) -> vk::AccelerationStructureKHR {
        self.slots[slot].as_
    }

    #[must_use]
    pub(crate) fn capacity(&self, slot: usize) -> u32 {
        self.slots[slot].capacity
    }

    /// 全部帧槽 TLAS 的 storage 字节合计（BRP 读数）。
    #[must_use]
    pub(crate) fn bytes(&self) -> u64 {
        self.slots.iter().map(|s| s.storage.allocation_size()).sum()
    }

    /// 录 TLAS 构建命令：实例数组（compute 本帧写）+ 同帧 BLAS 构建 → 单道屏障 →
    /// `cmd_build_acceleration_structures` → 屏障（构建写 → compute/片元 ray query 读）。
    pub(crate) fn record_build(
        &self,
        cb: vk::CommandBuffer,
        slot: usize,
        instance_buffer_address: vk::DeviceAddress,
        instance_count: u32,
        mode: TlasBuildMode,
    ) {
        let slot_state = &self.slots[slot];
        debug_assert!(
            instance_count <= slot_state.capacity,
            "TLAS 容量保证未先执行（实例数超容量）"
        );
        // 同帧新建 BLAS（AS 构建写）与 compute 写实例数组 → TLAS 构建读，统一在本道屏障收口。
        unsafe {
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::COMPUTE_SHADER
                    | vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR,
                src_access: vk::AccessFlags::SHADER_WRITE
                    | vk::AccessFlags::ACCELERATION_STRUCTURE_WRITE_KHR,
                dst_stage: vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR,
                dst_access: vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR
                    | vk::AccessFlags::SHADER_READ,
            }
            .record(&self.device, cb);
        }
        let instances = vk::AccelerationStructureGeometryInstancesDataKHR::default()
            .array_of_pointers(false)
            .data(vk::DeviceOrHostAddressConstKHR {
                device_address: instance_buffer_address,
            });
        let geometry = vk::AccelerationStructureGeometryKHR::default()
            .geometry_type(vk::GeometryTypeKHR::INSTANCES)
            .geometry(vk::AccelerationStructureGeometryDataKHR { instances });
        let vk_mode = match mode {
            TlasBuildMode::Build => vk::BuildAccelerationStructureModeKHR::BUILD,
            TlasBuildMode::Update => vk::BuildAccelerationStructureModeKHR::UPDATE,
        };
        let mut build_info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
            .ty(vk::AccelerationStructureTypeKHR::TOP_LEVEL)
            .flags(TLAS_BUILD_FLAGS)
            .mode(vk_mode)
            .dst_acceleration_structure(slot_state.as_)
            .geometries(std::slice::from_ref(&geometry))
            .scratch_data(vk::DeviceOrHostAddressKHR {
                device_address: slot_state.scratch_address,
            });
        if mode == TlasBuildMode::Update {
            build_info = build_info.src_acceleration_structure(slot_state.as_);
        }
        let range =
            vk::AccelerationStructureBuildRangeInfoKHR::default().primitive_count(instance_count);
        unsafe {
            self.accel.cmd_build_acceleration_structures(
                cb,
                std::slice::from_ref(&build_info),
                &[std::slice::from_ref(&range)],
            );
        }
        // 构建写 → 后续 compute（调试图/GI）与 fragment（RT 屏幕阴影）的 ray query 读。
        unsafe {
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR,
                src_access: vk::AccessFlags::ACCELERATION_STRUCTURE_WRITE_KHR,
                dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER
                    | vk::PipelineStageFlags::FRAGMENT_SHADER,
                dst_access: vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR
                    | vk::AccessFlags::SHADER_READ,
            }
            .record(&self.device, cb);
        }
    }
}

impl Drop for TlasFrame {
    fn drop(&mut self) {
        // 不等 GPU：退出时 teardown_vulkan 已先 device_wait_idle
        for slot in self.slots.drain(..) {
            unsafe {
                self.accel.destroy_acceleration_structure(slot.as_, None);
            }
            drop(slot.storage);
            drop(slot.scratch);
        }
    }
}

/// 新容量：需量 ×4/3，至少翻倍，按 1024 向上取整。
fn next_capacity(needed: u32) -> u32 {
    let target = needed
        .saturating_add(needed / 3)
        .max(needed.saturating_mul(2))
        .max(INITIAL_CAPACITY);
    align_up(u64::from(target), 1024) as u32
}

#[cfg(test)]
mod tests {
    use super::{next_capacity, INITIAL_CAPACITY};

    /// 容量只增且覆盖需量；小需量落到初始档。
    #[test]
    fn next_capacity_covers_need() {
        assert_eq!(next_capacity(1), INITIAL_CAPACITY);
        assert_eq!(next_capacity(INITIAL_CAPACITY), 2048);
        let c = next_capacity(5000);
        assert!(c >= 5000 && c.is_multiple_of(1024), "容量 {c} 不覆盖 5000");
    }
}
