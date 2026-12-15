//! GPU 常驻绘制数据：对象表 + 九种帧槽环 + set2 描述符 + 实例槽账。
//!
//! 各表按"谁写、怎么写"分开，原则是不覆盖在飞命令还在读的内容：
//! - **DEVICE_LOCAL（纯显存）**：对象表（`DeviceStorage`）、剔除标记环（b3，`DeviceStorage`）、
//!   遮挡标记环（b6，`DeviceStorage`）、LOD 档位环（b8，`DeviceStorage`）、命令环（b5，
//!   `IndirectCommands`）、TLAS 实例数组（b11，`TlasInstances`）。
//! - **HOST_VISIBLE（帧槽环）**：模型环（b1）、材质环（b2）、在场环（b4）、LOD 变体表环（b7）、
//!   缺口标记环（b9）、BLAS 地址表（b10），宿主写都在 `wait_for_slot` 的 fence 之后。
//! - **异步诊断镜像**：每帧槽一块按需增长的 `Readback` 缓冲（仅覆盖 `bound × 4B`），在 ② 段
//!   compute 末尾由 `vkCmdCopyBuffer` 异步拷出，供面板/统计两帧后零停顿读回；BRP 对账可随时经
//!   [`InstanceTable::readback_marks`] / [`InstanceTable::readback_occ_marks`] /
//!   [`InstanceTable::readback_lod_levels`] 显式读回设备最新值。
//!
//! 记录 ABI 常量、布局断言与 `pack_*`/`decode_*` 收在 [`super::instance_records`]。

use std::collections::HashMap;

use ash::{vk, Device};
use bevy::asset::AssetId;
use bevy::log::{debug, info};
use bevy::pbr::StandardMaterial;

use crate::common::error::{Result, VulkanError};

use crate::render::core::binding::descriptor_pool::allocate_descriptor_sets_with_pool;
use crate::render::core::binding::descriptor_writer::DescriptorWriter;
use crate::render::core::binding::set_layout::{
    stages, BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use crate::render::core::binding::table::Table;
use crate::render::core::device::barrier::MemoryBarrierDesc;
use crate::render::core::device::buffer::{
    align_up, BufferHandle, BufferRole, FrameRings, GpuBuffer, MemoryContract, ResidentBuffer,
    ResidentUsage,
};
use crate::render::core::device::context::Context;
use crate::render::core::device::one_shot_readback::{fill_device_buffer_ranges, readback_buffer};
use crate::render::core::device::slot_allocator::SlotAllocator;
use crate::render::MAX_FRAMES_IN_FLIGHT;

pub use super::instance_records::{
    conservative_world_aabb, decode_indirect_command, decode_lod_entry, decode_material_record,
    decode_model, decode_object_record, material_alpha_fields, material_is_transparent,
    pack_lod_entry, pack_material_record, pack_model, pack_object_record, IndirectCommandData,
    LodEntryData, MaterialRecordData, ObjectRecordData, BLAS_ADDRESS_SIZE, GAP_MARK_SIZE,
    INDIRECT_COMMAND_SIZE, LOD_ENTRY_SIZE, LOD_LEVEL_SIZE, LOD_TABLE_STRIDE, MARK_SIZE,
    MATERIAL_RECORD_SIZE, MAX_LOD_LEVELS, MODEL_STRIDE, NO_TEXTURE_INDEX, OBJECT_RECORD_SIZE,
    OBJECT_TABLE_CAPACITY, TLAS_INSTANCE_SIZE,
};
use super::instance_records::{MATERIAL_TABLE_CAPACITY, OCC_MARK_SIZE, PRESENCE_ENTRY_SIZE};

const SHARED: vk::ShaderStageFlags = stages(&[
    vk::ShaderStageFlags::COMPUTE,
    vk::ShaderStageFlags::VERTEX,
    vk::ShaderStageFlags::FRAGMENT,
]);
const COMPUTE: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;

/// set2 实例表：b0/b1/b2 图形与 compute 共读，b3..b9 compute 专属，b10/b11 光追可选。
pub(crate) static INSTANCE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "instance",
    &[
        BindingDesc::new(0, DescKind::StorageBuffer, SHARED),
        BindingDesc::new(1, DescKind::StorageBuffer, SHARED),
        BindingDesc::new(2, DescKind::StorageBuffer, SHARED),
        BindingDesc::new(3, DescKind::StorageBuffer, COMPUTE),
        BindingDesc::new(4, DescKind::StorageBuffer, COMPUTE),
        BindingDesc::new(5, DescKind::StorageBuffer, COMPUTE),
        BindingDesc::new(6, DescKind::StorageBuffer, COMPUTE),
        BindingDesc::new(7, DescKind::StorageBuffer, COMPUTE),
        BindingDesc::new(8, DescKind::StorageBuffer, COMPUTE),
        BindingDesc::new(9, DescKind::StorageBuffer, COMPUTE),
        BindingDesc::new(10, DescKind::StorageBuffer, COMPUTE)
            .array(1, vk::DescriptorBindingFlags::PARTIALLY_BOUND),
        BindingDesc::new(11, DescKind::StorageBuffer, COMPUTE)
            .array(1, vk::DescriptorBindingFlags::PARTIALLY_BOUND),
    ],
);

/// 单帧异步诊断拷贝指令：把 b3/b6/b8 有效前缀（`copy_bytes`）拷进本槽 `Readback` 缓冲。
#[derive(Clone, Copy)]
pub struct InstanceDiagCopy {
    pub mark_src: BufferHandle,
    pub occ_src: BufferHandle,
    pub lod_src: BufferHandle,
    pub dst: BufferHandle,
    pub copy_bytes: u64,
    pub stride: u64,
}

/// 一帧对 `DeviceStorage` 可见性环（b3/b6/b8）的 GPU 侧清零/默认填充与异步诊断拷贝束。
#[derive(Default)]
pub struct VisibilityRingOps {
    /// 视锥剔除关闭且非空时，GPU 侧把 b3 前 `bound` 槽填 1（全可见）。
    pub fill_marks_visible: Option<(BufferHandle, u32)>,
    /// 遮挡剔除跳过且非空时，GPU 侧把 b6 前 `bound` 槽填 1（全可见）。
    pub fill_occ_visible: Option<(BufferHandle, u32)>,
    /// LOD 变体表脏行需在选档前 GPU 侧把对应 b8 槽清 0（重置迟滞历史）。
    pub clear_lod_slots: Vec<u32>,
    /// b8 LOD 档位环句柄（供 `clear_lod_slots` 写入）。
    pub lod_level_buffer: Option<BufferHandle>,
    /// LOD 关闭且非空时，GPU 侧把 b8 前 `bound` 槽填 0（最细档）。
    pub fill_lod_zero: Option<(BufferHandle, u32)>,
    /// 异步诊断镜像拷贝（② 段末尾录入，零停顿）。
    pub diag_copy: Option<InstanceDiagCopy>,
}

impl VisibilityRingOps {
    /// 视锥剔除关闭时录 GPU 全可见填充 + `TRANSFER → COMPUTE` 屏障。
    ///
    /// # Safety
    /// `cb` 处于录制状态，且填充目标句柄在提交执行完前有效。
    pub(crate) unsafe fn record_fill_marks(&self, device: &Device, cb: vk::CommandBuffer) {
        if let Some((buf, bound)) = self.fill_marks_visible
            && bound > 0
        {
            unsafe {
                device.cmd_fill_buffer(cb, buf.raw(), 0, u64::from(bound) * MARK_SIZE, 1);
                transfer_to_compute_barrier().record(device, cb);
            }
        }
    }

    /// 遮挡跳过时录 GPU 全可见填充 + `TRANSFER → COMPUTE|TRANSFER` 屏障。
    ///
    /// # Safety
    /// `cb` 处于录制状态，且填充目标句柄在提交执行完前有效。
    pub(crate) unsafe fn record_fill_occ(&self, device: &Device, cb: vk::CommandBuffer) {
        if let Some((buf, bound)) = self.fill_occ_visible
            && bound > 0
        {
            unsafe {
                device.cmd_fill_buffer(cb, buf.raw(), 0, u64::from(bound) * OCC_MARK_SIZE, 1);
                transfer_to_compute_barrier().record(device, cb);
            }
        }
    }

    /// LOD 脏行清零（若开启选档）或 LOD 关闭整段填 0。
    ///
    /// # Safety
    /// `cb` 处于录制状态，且填充目标句柄在提交执行完前有效。
    pub(crate) unsafe fn record_lod_prep(&self, device: &Device, cb: vk::CommandBuffer) {
        if let Some((buf, bound)) = self.fill_lod_zero
            && bound > 0
        {
            unsafe {
                device.cmd_fill_buffer(cb, buf.raw(), 0, u64::from(bound) * LOD_LEVEL_SIZE, 0);
                transfer_to_compute_barrier().record(device, cb);
            }
            return;
        }
        if !self.clear_lod_slots.is_empty()
            && let Some(buf) = self.lod_level_buffer
        {
            unsafe {
                for &slot in &self.clear_lod_slots {
                    device.cmd_fill_buffer(
                        cb,
                        buf.raw(),
                        u64::from(slot) * LOD_LEVEL_SIZE,
                        LOD_LEVEL_SIZE,
                        0,
                    );
                }
                transfer_to_compute_barrier().record(device, cb);
            }
        }
    }

    /// ② 段剔除/遮挡/LOD 完成后把 b3/b6/b8 有效前缀异步拷入本槽 `Readback` 镜像。
    ///
    /// # Safety
    /// `cb` 处于录制状态，源与目标 buffer 句柄在提交执行完前有效且本槽镜像处于空闲态。
    pub(crate) unsafe fn record_diag_copy(&self, device: &Device, cb: vk::CommandBuffer) {
        let Some(copy) = self.diag_copy else {
            return;
        };
        if copy.copy_bytes == 0 {
            return;
        }
        unsafe {
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::COMPUTE_SHADER
                    | vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::SHADER_WRITE | vk::AccessFlags::TRANSFER_WRITE,
                dst_stage: vk::PipelineStageFlags::TRANSFER,
                dst_access: vk::AccessFlags::TRANSFER_READ,
            }
            .record(device, cb);
            for (src, dst_offset) in [
                (copy.mark_src, 0),
                (copy.occ_src, copy.stride),
                (copy.lod_src, copy.stride * 2),
            ] {
                let region = vk::BufferCopy::default()
                    .src_offset(0)
                    .dst_offset(dst_offset)
                    .size(copy.copy_bytes);
                device.cmd_copy_buffer(
                    cb,
                    src.raw(),
                    copy.dst.raw(),
                    std::slice::from_ref(&region),
                );
            }
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::TRANSFER_WRITE,
                dst_stage: vk::PipelineStageFlags::HOST,
                dst_access: vk::AccessFlags::HOST_READ,
            }
            .record(device, cb);
        }
    }
}

fn transfer_to_compute_barrier() -> MemoryBarrierDesc {
    MemoryBarrierDesc {
        src_stage: vk::PipelineStageFlags::TRANSFER,
        src_access: vk::AccessFlags::TRANSFER_WRITE,
        dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER | vk::PipelineStageFlags::TRANSFER,
        dst_access: vk::AccessFlags::SHADER_READ
            | vk::AccessFlags::SHADER_WRITE
            | vk::AccessFlags::TRANSFER_READ,
    }
}

/// 打包 set2 描述符绑定用的 12 份 buffer 引用（消除 13 参构造签名）。
struct InstanceRingBuffers<'a> {
    object_buffer: &'a ResidentBuffer,
    model_rings: &'a FrameRings,
    material_rings: &'a FrameRings,
    mark_rings: &'a FrameRings,
    occ_mark_rings: &'a FrameRings,
    presence_rings: &'a FrameRings,
    command_rings: &'a FrameRings,
    lod_table_rings: &'a FrameRings,
    lod_level_rings: &'a FrameRings,
    gap_mark_rings: &'a FrameRings,
    blas_address_rings: Option<&'a FrameRings>,
    tlas_instance_rings: Option<&'a FrameRings>,
}

/// GPU 常驻绘制数据（对象表 + 九种帧槽环 + 异步诊断回读镜像）+ 实例槽账 + set2 描述符。
#[derive(bevy::prelude::Resource)]
pub struct InstanceTable {
    device: Device,
    contract: MemoryContract,
    object_buffer: ResidentBuffer,
    model_rings: FrameRings,
    material_rings: FrameRings,
    mark_rings: FrameRings,
    occ_mark_rings: FrameRings,
    presence_rings: FrameRings,
    command_rings: FrameRings,
    lod_table_rings: FrameRings,
    lod_level_rings: FrameRings,
    gap_mark_rings: FrameRings,
    blas_address_rings: Option<FrameRings>,
    tlas_instance_rings: Option<FrameRings>,
    /// 每帧槽一份懒增长 `Readback` 镜像（仅覆盖 `3 × align_up(bound*4, 256)`，零 VRAM）。
    diag_readback: [Option<GpuBuffer>; MAX_FRAMES_IN_FLIGHT],
    diag_stride: [u64; MAX_FRAMES_IN_FLIGHT],
    diag_copied_bound: [u32; MAX_FRAMES_IN_FLIGHT],
    object_slots: SlotAllocator,
    material_slots: HashMap<AssetId<StandardMaterial>, u32>,
    used_materials: u32,
    set2_layout: vk::DescriptorSetLayout,
    frame_sets: Vec<vk::DescriptorSet>,
    pool: vk::DescriptorPool,
    slots_retired_total: u64,
}

impl Table for InstanceTable {
    const DESC: &'static SetLayoutDesc = &INSTANCE_SET_DESC;
}

impl InstanceTable {
    /// 建表：对象表与 b3/b6/b8/b5 纯显存环 + 其余宿主帧槽环 → set2 描述符 → GPU 初值填充。
    ///
    /// # Errors
    /// buffer/描述符创建失败，或设备侧初值填充提交失败。
    pub fn new(ctx: &Context, ray_tracing: bool) -> Result<Self> {
        const MIB: u64 = 1024 * 1024;
        let device = &ctx.device;
        let contract = ctx.memory_contract();
        let sharing_families = ctx.sharing_families();
        let per_object = |stride: u64| align_up(u64::from(OBJECT_TABLE_CAPACITY) * stride, MIB);

        let object_bytes = per_object(OBJECT_RECORD_SIZE);
        let model_bytes = per_object(MODEL_STRIDE);
        let material_bytes = align_up(
            u64::from(MATERIAL_TABLE_CAPACITY) * MATERIAL_RECORD_SIZE,
            MIB,
        );
        let mark_bytes = per_object(MARK_SIZE);
        let occ_mark_bytes = per_object(OCC_MARK_SIZE);
        let presence_bytes = per_object(PRESENCE_ENTRY_SIZE);
        let command_bytes = per_object(INDIRECT_COMMAND_SIZE);
        let lod_table_bytes = per_object(LOD_TABLE_STRIDE);
        let lod_level_bytes = per_object(LOD_LEVEL_SIZE);
        let gap_mark_bytes = per_object(GAP_MARK_SIZE);
        let blas_address_bytes = per_object(BLAS_ADDRESS_SIZE);
        let tlas_instance_bytes = per_object(TLAS_INSTANCE_SIZE);

        let object_buffer = ResidentBuffer::with_families(
            device,
            contract,
            object_bytes,
            BufferRole::DeviceStorage,
            ResidentUsage::HostSlotSwap,
            &sharing_families,
        )?;
        let model_rings = FrameRings::new(device, contract, model_bytes, BufferRole::Storage)?;
        let material_rings =
            FrameRings::new(device, contract, material_bytes, BufferRole::Storage)?;
        // 纯 GPU 写环迁入 DEVICE_LOCAL，消除每帧 compute 跨 PCIe 读写
        let mark_rings = FrameRings::new(device, contract, mark_bytes, BufferRole::DeviceStorage)?;
        let occ_mark_rings =
            FrameRings::new(device, contract, occ_mark_bytes, BufferRole::DeviceStorage)?;
        let presence_rings =
            FrameRings::new(device, contract, presence_bytes, BufferRole::Storage)?;
        let command_rings = FrameRings::new(
            device,
            contract,
            command_bytes,
            BufferRole::IndirectCommands,
        )?;
        let lod_table_rings =
            FrameRings::new(device, contract, lod_table_bytes, BufferRole::Storage)?;
        let lod_level_rings =
            FrameRings::new(device, contract, lod_level_bytes, BufferRole::DeviceStorage)?;
        let gap_mark_rings =
            FrameRings::new(device, contract, gap_mark_bytes, BufferRole::Storage)?;
        let blas_address_rings = if ray_tracing {
            Some(FrameRings::new(
                device,
                contract,
                blas_address_bytes,
                BufferRole::Storage,
            )?)
        } else {
            None
        };
        let tlas_instance_rings = if ray_tracing {
            Some(FrameRings::new(
                device,
                contract,
                tlas_instance_bytes,
                BufferRole::TlasInstances,
            )?)
        } else {
            None
        };

        let ring_refs = InstanceRingBuffers {
            object_buffer: &object_buffer,
            model_rings: &model_rings,
            material_rings: &material_rings,
            mark_rings: &mark_rings,
            occ_mark_rings: &occ_mark_rings,
            presence_rings: &presence_rings,
            command_rings: &command_rings,
            lod_table_rings: &lod_table_rings,
            lod_level_rings: &lod_level_rings,
            gap_mark_rings: &gap_mark_rings,
            blas_address_rings: blas_address_rings.as_ref(),
            tlas_instance_rings: tlas_instance_rings.as_ref(),
        };
        let (set2_layout, frame_sets, pool) =
            unsafe { Self::create_descriptor_objects(device, &ring_refs) }?;

        // 一次性 GPU 侧初值填充：档位环清 0（最细档迟滞初值），标记/遮挡环填 1（全可见初值）。
        let mut init_fills = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT * 3);
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            init_fills.push((lod_level_rings.raw(slot).raw(), 0, vk::WHOLE_SIZE, 0u32));
            init_fills.push((mark_rings.raw(slot).raw(), 0, vk::WHOLE_SIZE, 1u32));
            init_fills.push((occ_mark_rings.raw(slot).raw(), 0, vk::WHOLE_SIZE, 1u32));
        }
        let tables = Self {
            device: device.clone(),
            contract: contract.clone(),
            object_buffer,
            model_rings,
            material_rings,
            mark_rings,
            occ_mark_rings,
            presence_rings,
            command_rings,
            lod_table_rings,
            lod_level_rings,
            gap_mark_rings,
            blas_address_rings,
            tlas_instance_rings,
            diag_readback: std::array::from_fn(|_| None),
            diag_stride: [0; MAX_FRAMES_IN_FLIGHT],
            diag_copied_bound: [0; MAX_FRAMES_IN_FLIGHT],
            object_slots: SlotAllocator::new(OBJECT_TABLE_CAPACITY),
            material_slots: HashMap::new(),
            used_materials: 0,
            set2_layout,
            frame_sets,
            pool,
            slots_retired_total: 0,
        };
        fill_device_buffer_ranges(ctx, &init_fills)?;
        info!(
            "GPU 常驻绘制数据就绪:对象表 {OBJECT_TABLE_CAPACITY} 槽({object_bytes}B,DEVICE_LOCAL,记录 48B/槽写一次)\
             + 模型环 {MODEL_STRIDE}B ×{MAX_FRAMES_IN_FLIGHT}({model_bytes}B/槽)\
             + 材质环 {MATERIAL_RECORD_SIZE}B ×{MAX_FRAMES_IN_FLIGHT}({material_bytes}B/槽,容量 {MATERIAL_TABLE_CAPACITY})\
             + 标记/遮挡/LOD档位三环各 ×{MAX_FRAMES_IN_FLIGHT}({mark_bytes}B/槽,DEVICE_LOCAL)\
             + 在场环 {PRESENCE_ENTRY_SIZE}B/槽 ×{MAX_FRAMES_IN_FLIGHT}({presence_bytes}B/槽)\
             + 命令环 {INDIRECT_COMMAND_SIZE}B/槽 ×{MAX_FRAMES_IN_FLIGHT}({command_bytes}B/槽,DEVICE_LOCAL)\
             + LOD 变体表环 {LOD_TABLE_STRIDE}B/槽 ×{MAX_FRAMES_IN_FLIGHT}({lod_table_bytes}B/槽,{MAX_LOD_LEVELS} 档)\
             + 缺口标记环 {GAP_MARK_SIZE}B/槽 ×{MAX_FRAMES_IN_FLIGHT}({gap_mark_bytes}B/槽);\
             光线求交: b10({}) + b11({})",
            if ray_tracing {
                format!("{blas_address_bytes}B")
            } else {
                "关".to_owned()
            },
            if ray_tracing {
                format!("{tlas_instance_bytes}B")
            } else {
                "关".to_owned()
            },
        );
        Ok(tables)
    }

    /// # Safety
    /// `rings` 内全部 buffer 句柄须刚创建成功且寿命覆盖描述符写入完成。
    unsafe fn create_descriptor_objects(
        device: &Device,
        rings: &InstanceRingBuffers<'_>,
    ) -> Result<(
        vk::DescriptorSetLayout,
        Vec<vk::DescriptorSet>,
        vk::DescriptorPool,
    )> {
        unsafe {
            let set2_layout = INSTANCE_SET_DESC.create(device)?;
            let (pool, sets) = allocate_descriptor_sets_with_pool(
                device,
                &[(&INSTANCE_SET_DESC, set2_layout, MAX_FRAMES_IN_FLIGHT as u32)],
            )
            .inspect_err(|_| {
                device.destroy_descriptor_set_layout(set2_layout, None);
            })?;
            for (frame, set) in sets.iter().enumerate() {
                let mut writer = DescriptorWriter::new(&INSTANCE_SET_DESC, *set);
                writer.buffer(
                    0,
                    rings.object_buffer.buffer(),
                    0,
                    OBJECT_TABLE_CAPACITY as u64 * OBJECT_RECORD_SIZE,
                );
                for (binding, buffer, range) in [
                    (
                        1u32,
                        &rings.model_rings[frame],
                        OBJECT_TABLE_CAPACITY as u64 * MODEL_STRIDE,
                    ),
                    (
                        2,
                        &rings.material_rings[frame],
                        MATERIAL_TABLE_CAPACITY as u64 * MATERIAL_RECORD_SIZE,
                    ),
                    (
                        3,
                        &rings.mark_rings[frame],
                        OBJECT_TABLE_CAPACITY as u64 * MARK_SIZE,
                    ),
                    (
                        4,
                        &rings.presence_rings[frame],
                        OBJECT_TABLE_CAPACITY as u64 * PRESENCE_ENTRY_SIZE,
                    ),
                    (
                        5,
                        &rings.command_rings[frame],
                        OBJECT_TABLE_CAPACITY as u64 * INDIRECT_COMMAND_SIZE,
                    ),
                    (
                        6,
                        &rings.occ_mark_rings[frame],
                        OBJECT_TABLE_CAPACITY as u64 * OCC_MARK_SIZE,
                    ),
                    (
                        7,
                        &rings.lod_table_rings[frame],
                        OBJECT_TABLE_CAPACITY as u64 * LOD_TABLE_STRIDE,
                    ),
                    (
                        8,
                        &rings.lod_level_rings[frame],
                        OBJECT_TABLE_CAPACITY as u64 * LOD_LEVEL_SIZE,
                    ),
                    (
                        9,
                        &rings.gap_mark_rings[frame],
                        OBJECT_TABLE_CAPACITY as u64 * GAP_MARK_SIZE,
                    ),
                ] {
                    writer.buffer(binding, buffer.buffer(), 0, range);
                }
                if let (Some(address), Some(instances)) =
                    (rings.blas_address_rings, rings.tlas_instance_rings)
                {
                    writer.buffer(
                        10,
                        address.slot(frame).buffer(),
                        0,
                        OBJECT_TABLE_CAPACITY as u64 * BLAS_ADDRESS_SIZE,
                    );
                    writer.buffer(
                        11,
                        instances.slot(frame).buffer(),
                        0,
                        OBJECT_TABLE_CAPACITY as u64 * TLAS_INSTANCE_SIZE,
                    );
                }
                writer.submit(device).inspect_err(|_| {
                    device.destroy_descriptor_pool(pool, None);
                    device.destroy_descriptor_set_layout(set2_layout, None);
                })?;
            }
            Ok((set2_layout, sets, pool))
        }
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        SetLayout::new(&INSTANCE_SET_DESC, self.set2_layout)
    }

    #[must_use]
    pub fn frame_set(&self, frame: usize) -> DescSet {
        DescSet::new(Self::DESC, self.frame_sets[frame])
    }

    #[must_use]
    pub fn object_buffer(&self) -> BufferHandle {
        self.object_buffer.buffer()
    }

    #[must_use]
    pub fn model_ring(&mut self, frame: usize) -> &mut GpuBuffer {
        self.model_rings.slot_mut(frame)
    }

    #[must_use]
    pub fn material_ring(&mut self, frame: usize) -> &mut GpuBuffer {
        self.material_rings.slot_mut(frame)
    }

    /// 第 `frame` 帧槽的剔除标记环设备句柄（DEVICE_LOCAL）。
    #[must_use]
    pub fn mark_buffer(&self, frame: usize) -> BufferHandle {
        self.mark_rings.raw(frame)
    }

    /// 第 `frame` 帧槽的遮挡标记环设备句柄（DEVICE_LOCAL）。
    #[must_use]
    pub fn occ_mark_buffer(&self, frame: usize) -> BufferHandle {
        self.occ_mark_rings.raw(frame)
    }

    #[must_use]
    pub fn presence_ring(&mut self, frame: usize) -> &mut GpuBuffer {
        self.presence_rings.slot_mut(frame)
    }

    #[must_use]
    pub fn indirect_buffer(&self, frame: usize) -> BufferHandle {
        self.command_rings.raw(frame)
    }

    #[must_use]
    pub fn lod_table_ring(&mut self, frame: usize) -> &mut GpuBuffer {
        self.lod_table_rings.slot_mut(frame)
    }

    /// 第 `frame` 帧槽的 LOD 档位环设备句柄（DEVICE_LOCAL）。
    #[must_use]
    pub fn lod_level_buffer(&self, frame: usize) -> BufferHandle {
        self.lod_level_rings.raw(frame)
    }

    pub fn gap_mark_ring(&mut self, frame: usize) -> &mut GpuBuffer {
        self.gap_mark_rings.slot_mut(frame)
    }

    pub fn blas_address_ring(&mut self, frame: usize) -> Option<&mut GpuBuffer> {
        self.blas_address_rings
            .as_mut()
            .map(|rings| rings.slot_mut(frame))
    }

    #[must_use]
    pub fn tlas_instance_buffer(&self, frame: usize) -> Option<BufferHandle> {
        self.tlas_instance_rings
            .as_ref()
            .map(|rings| rings.slot(frame).buffer())
    }

    /// 准备本帧槽的异步诊断回读镜像（`wait_for_slot` 之后调用，按需增长，零停顿）。
    ///
    /// # Errors
    /// `Readback` 缓冲创建失败。
    pub fn prepare_diag_readback(
        &mut self,
        slot: usize,
        bound: u32,
    ) -> Result<Option<InstanceDiagCopy>> {
        if bound == 0 {
            return Ok(None);
        }
        let copy_bytes = u64::from(bound) * MARK_SIZE;
        let stride = align_up(copy_bytes, 256);
        let needed = stride * 3;
        let need_alloc = self.diag_readback[slot]
            .as_ref()
            .is_none_or(|b| b.allocation_size() < needed);
        if need_alloc {
            let cap = needed.max(4096);
            let buf = GpuBuffer::create(&self.device, &self.contract, cap, BufferRole::Readback)?;
            self.diag_readback[slot] = Some(buf);
            // 换了新缓冲后旧槽数据无效，待本帧提交后再发布有效长度
            self.diag_copied_bound[slot] = 0;
        }
        self.diag_stride[slot] = stride;
        let dst = self.diag_readback[slot]
            .as_ref()
            .map(GpuBuffer::buffer)
            .ok_or_else(|| VulkanError::Contract("内部矛盾：diag_readback 分配后仍缺席".into()))?;
        Ok(Some(InstanceDiagCopy {
            mark_src: self.mark_rings.raw(slot),
            occ_src: self.occ_mark_rings.raw(slot),
            lod_src: self.lod_level_rings.raw(slot),
            dst,
            copy_bytes,
            stride,
        }))
    }

    /// 帧提交成功后发布本槽异步诊断镜像的有效长度（未拷出时传 `0` 清除旧槽陈旧数据）。
    pub fn on_diag_submitted(&mut self, slot: usize, bound: u32) {
        self.diag_copied_bound[slot] = bound;
    }

    /// 本槽异步诊断镜像是否已包含上一轮 GPU 拷出的有效数据。
    #[must_use]
    pub fn has_diag_snapshot(&self, slot: usize) -> bool {
        self.diag_copied_bound[slot] > 0 && self.diag_readback[slot].is_some()
    }

    /// 读取两帧前异步拷入本槽镜像的剔除标记（`wait_for_slot` 之后，零停顿）。
    ///
    /// # Errors
    /// `Readback` 映射读取失败。
    pub fn read_diag_marks(&mut self, slot: usize, bound: u32) -> Result<Vec<u32>> {
        self.read_diag_section(slot, 0, bound, 1)
    }

    /// 读取两帧前异步拷入本槽镜像的遮挡标记（`wait_for_slot` 之后，零停顿）。
    ///
    /// # Errors
    /// `Readback` 映射读取失败。
    pub fn read_diag_occ_marks(&mut self, slot: usize, bound: u32) -> Result<Vec<u32>> {
        self.read_diag_section(slot, 1, bound, 1)
    }

    /// 读取两帧前异步拷入本槽镜像的 LOD 档位（`wait_for_slot` 之后，零停顿）。
    ///
    /// # Errors
    /// `Readback` 映射读取失败。
    pub fn read_diag_lod_levels(&mut self, slot: usize, bound: u32) -> Result<Vec<u32>> {
        self.read_diag_section(slot, 2, bound, 0)
    }

    fn read_diag_section(
        &mut self,
        slot: usize,
        section: u64,
        bound: u32,
        default_val: u32,
    ) -> Result<Vec<u32>> {
        let copied = self.diag_copied_bound[slot].min(bound) as usize;
        if copied == 0 {
            return Ok(vec![default_val; bound as usize]);
        }
        let Some(buf) = self.diag_readback[slot].as_mut() else {
            return Ok(vec![default_val; bound as usize]);
        };
        let mut raw = vec![0u8; copied * 4];
        buf.read(section * self.diag_stride[slot], &mut raw)?;
        let mut out: Vec<u32> = raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect();
        if out.len() < bound as usize {
            out.resize(bound as usize, default_val);
        }
        Ok(out)
    }

    /// 低频 BRP 按需显式回读剔除标记环（经 `one_shot_readback` 拷回，绝不在帧热路径调用）。
    ///
    /// # Errors
    /// 回读提交/映射失败。
    pub fn readback_marks(&self, ctx: &Context, frame: usize, count: usize) -> Result<Vec<u32>> {
        readback_u32_ring(ctx, self.mark_rings.raw(frame), count)
    }

    /// 低频 BRP 按需显式回读遮挡标记环。
    ///
    /// # Errors
    /// 回读提交/映射失败。
    pub fn readback_occ_marks(&self, ctx: &Context, frame: usize, count: usize) -> Result<Vec<u32>> {
        readback_u32_ring(ctx, self.occ_mark_rings.raw(frame), count)
    }

    /// 低频 BRP 按需显式回读 LOD 档位环。
    ///
    /// # Errors
    /// 回读提交/映射失败。
    pub fn readback_lod_levels(
        &self,
        ctx: &Context,
        frame: usize,
        count: usize,
    ) -> Result<Vec<u32>> {
        readback_u32_ring(ctx, self.lod_level_rings.raw(frame), count)
    }

    pub fn alloc_object_slot(&mut self) -> Result<u32> {
        self.object_slots.alloc().ok_or_else(|| {
            VulkanError::Capacity(format!(
                "对象表容量耗尽:已用 {}/{OBJECT_TABLE_CAPACITY}——超过压测设定的实例规模,\
                 显式报错,不静默截断",
                self.object_slots.high_water()
            ))
        })
    }

    pub fn retire_object_slot(&mut self, slot: u32) {
        self.object_slots.retire(slot);
    }

    pub fn drain_graveyard(
        &mut self,
        wait_draws: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Vec<u32>> {
        if self.object_slots.retired_count() == 0 {
            return Ok(Vec::new());
        }
        wait_draws()?;
        let slots = self.object_slots.drain_retired_slots();
        self.slots_retired_total += slots.len() as u64;
        debug!(
            "对象表待回收队列排空:归还 {} 个实例槽(图形最后使用已过,可复用;旧记录待清零)",
            slots.len()
        );
        Ok(slots)
    }

    pub fn ensure_material_slot(&mut self, id: AssetId<StandardMaterial>) -> Result<u32> {
        if let Some(&slot) = self.material_slots.get(&id) {
            return Ok(slot);
        }
        if self.used_materials >= MATERIAL_TABLE_CAPACITY {
            return Err(VulkanError::Capacity(format!(
                "材质槽容量耗尽:{}/{MATERIAL_TABLE_CAPACITY}——唯一材质数超出上界,显式报错不截断",
                self.used_materials
            )));
        }
        let slot = self.used_materials;
        self.used_materials += 1;
        self.material_slots.insert(id, slot);
        Ok(slot)
    }

    #[must_use]
    pub fn material_slot(&self, id: AssetId<StandardMaterial>) -> Option<u32> {
        self.material_slots.get(&id).copied()
    }

    #[must_use]
    pub fn used_object_slots(&self) -> u32 {
        self.object_slots.high_water()
    }

    #[must_use]
    pub fn capacity_objects(&self) -> u32 {
        self.object_slots.capacity()
    }

    #[must_use]
    pub fn used_material_slots(&self) -> u32 {
        self.used_materials
    }

    #[must_use]
    pub fn capacity_materials(&self) -> u32 {
        MATERIAL_TABLE_CAPACITY
    }

    #[must_use]
    pub fn graveyard_count(&self) -> usize {
        self.object_slots.retired_count()
    }

    #[must_use]
    pub fn slots_retired_total(&self) -> u64 {
        self.slots_retired_total
    }
}

fn readback_u32_ring(ctx: &Context, buffer: BufferHandle, count: usize) -> Result<Vec<u32>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let mut bytes = vec![0u8; count * 4];
    readback_buffer(ctx, buffer, &mut bytes)?;
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect())
}

impl Drop for InstanceTable {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device
                .destroy_descriptor_set_layout(self.set2_layout, None);
        }
    }
}
