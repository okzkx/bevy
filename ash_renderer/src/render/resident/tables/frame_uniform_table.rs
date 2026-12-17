//! set1 每帧 UBO 表：按帧槽持有 `FrameUniform` 缓冲与描述符集。
//! 352B 数据结构与 `pack`/`unpack` 编解码收在 [`super::frame_uniforms`]。

use ash::{vk, Device};

use crate::common::error::Result;
use crate::render::core::binding::descriptor_pool::allocate_descriptor_sets_with_pool;
use crate::render::core::binding::descriptor_writer::DescriptorWriter;
use crate::render::core::binding::set_layout::{
    stages, BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use crate::render::core::binding::table::Table;
use crate::render::core::device::buffer::{
    BufferHandle, BufferRole, FrameRings, GpuBuffer, MemoryContract,
};
use crate::render::core::device::context::MAX_FRAMES_IN_FLIGHT;

use super::frame_uniforms::identity_frame_uniforms;
pub use super::frame_uniforms::{
    pack_frame_uniforms, unpack_frame_uniforms, FrameUniformsData, FRAME_MODE_AO, FRAME_MODE_DEPTH,
    FRAME_MODE_IBL_DIFFUSE, FRAME_MODE_IBL_SPECULAR, FRAME_MODE_LAMBERT, FRAME_MODE_METALLIC,
    FRAME_MODE_NORMAL, FRAME_MODE_POSITION, FRAME_MODE_PROBE_BUCKETS, FRAME_MODE_REFLECTANCE,
    FRAME_MODE_ROUGHNESS, FRAME_MODE_SSAO, FRAME_MODE_UNLIT, FRAME_UBO_SIZE,
    PLACEHOLDER_DIR_TO_LIGHT,
};

/// set1 每帧 UBO（b0，[`FRAME_UBO_SIZE`]）。
pub(crate) static FRAME_UNIFORM_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "frame",
    &[BindingDesc::new(
        0,
        DescKind::UniformBuffer,
        stages(&[
            vk::ShaderStageFlags::COMPUTE,
            vk::ShaderStageFlags::VERTEX,
            vk::ShaderStageFlags::FRAGMENT,
        ]),
    )],
);

/// set1 每帧 UBO 与描述符集，按帧槽各一份。
#[derive(bevy::prelude::Resource)]
pub struct FrameUniformTable {
    device: Device,
    layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    ubos: FrameRings,
}

impl Table for FrameUniformTable {
    const DESC: &'static SetLayoutDesc = &FRAME_UNIFORM_SET_DESC;
}

impl FrameUniformTable {
    /// 每帧槽建一份 UBO（写入 identity 初值）和一个 set，并把 UBO 写进 set。
    ///
    /// # Errors
    /// Vulkan 创建/分配失败、UBO 写入失败。
    pub fn new(device: &Device, contract: &MemoryContract) -> Result<Self> {
        let initial = pack_frame_uniforms(&identity_frame_uniforms());
        let mut ubos = FrameRings::new(device, contract, FRAME_UBO_SIZE, BufferRole::FrameUniform)?;
        for ubo in ubos.iter_mut() {
            ubo.write(0, &initial)?;
        }
        let layout = FRAME_UNIFORM_SET_DESC.create(device)?;
        let (pool, sets) = unsafe {
            allocate_descriptor_sets_with_pool(
                device,
                &[(&FRAME_UNIFORM_SET_DESC, layout, MAX_FRAMES_IN_FLIGHT as u32)],
            )
        }
        .inspect_err(|_| unsafe {
            device.destroy_descriptor_set_layout(layout, None);
        })?;
        let this = Self {
            device: device.clone(),
            layout,
            pool,
            sets,
            ubos,
        };
        for (set, ubo) in this.sets.iter().zip(this.ubos.iter()) {
            let mut writer = DescriptorWriter::new(&FRAME_UNIFORM_SET_DESC, *set);
            writer.buffer(0, ubo.buffer(), 0, FRAME_UBO_SIZE);
            writer.submit(device)?;
        }
        Ok(this)
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        SetLayout::new(&FRAME_UNIFORM_SET_DESC, self.layout)
    }

    #[must_use]
    pub fn frame_set(&self, frame: usize) -> DescSet {
        DescSet::new(Self::DESC, self.sets[frame])
    }

    pub fn ubo(&mut self, frame: usize) -> &mut GpuBuffer {
        self.ubos.slot_mut(frame)
    }

    #[must_use]
    pub fn ubo_handle(&self, frame: usize) -> BufferHandle {
        self.ubos.raw(frame)
    }
}

impl Drop for FrameUniformTable {
    fn drop(&mut self) {
        unsafe {
            if self.pool != vk::DescriptorPool::null() {
                self.device.destroy_descriptor_pool(self.pool, None);
            }
            if self.layout != vk::DescriptorSetLayout::null() {
                self.device.destroy_descriptor_set_layout(self.layout, None);
            }
        }
    }
}
