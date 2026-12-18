//! 场景求交描述符集（分辨率无关，常驻）：托管 [`RAY_SCENE_SET_DESC`]（b0 TLAS / b1 顶点池 /
//! b2 索引池），窗口 resize 时完全不动，确保 GI 与 RT 阴影在连续 resize 期间零断链。

use ash::{vk, Device};
use bevy::log::debug;

use ash_render_core::error::Result;
use ash_render_core::core::binding::descriptor_pool::allocate_descriptor_sets_with_pool;
use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
use ash_render_core::core::binding::set_layout::{DescSet, SetLayout};
use ash_render_core::core::device::buffer::BufferHandle;
use ash_render_core::resident::assets::mesh_pool::MeshPool;
use ash_render_core::{core::device::context::Context, core::device::context::MAX_FRAMES_IN_FLIGHT};

use super::pipelines::RAY_SCENE_SET_DESC;

type SceneBindingKey = (
    BufferHandle,
    BufferHandle,
    [vk::AccelerationStructureKHR; MAX_FRAMES_IN_FLIGHT],
);

/// 场景求交常驻描述符集（按帧槽各一份，仅 TLAS/网格池句柄变化时重写）。
pub struct RaySceneSet {
    device: Device,
    layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    bound: Option<SceneBindingKey>,
}

impl RaySceneSet {
    /// 创建布局、池与按帧槽描述符集（尚未写入句柄，等首帧网格池与 TLAS 齐备后写入）。
    ///
    /// # Errors
    /// 布局、描述符池或描述符集创建失败。
    pub fn new(ctx: &Context) -> Result<Self> {
        let layout = RAY_SCENE_SET_DESC.create(&ctx.device)?;
        let (pool, sets) = match unsafe {
            allocate_descriptor_sets_with_pool(
                &ctx.device,
                &[(&RAY_SCENE_SET_DESC, layout, MAX_FRAMES_IN_FLIGHT as u32)],
            )
        } {
            Ok(alloc) => alloc,
            Err(err) => {
                unsafe { ctx.device.destroy_descriptor_set_layout(layout, None) };
                return Err(err);
            }
        };
        Ok(Self {
            device: ctx.device.clone(),
            layout,
            pool,
            sets,
            bound: None,
        })
    }

    /// 句柄齐备时写入全部帧槽的 `RAY_SCENE_SET_DESC`；仅当顶点池、索引池或 TLAS 句柄变化时重写。
    /// 返回是否已就绪（`false` = 网格池尚未建立）。
    ///
    /// # Errors
    /// 描述符写入校验失败。
    pub fn ensure_bindings(
        &mut self,
        tlas: [vk::AccelerationStructureKHR; MAX_FRAMES_IN_FLIGHT],
        pool: &MeshPool,
    ) -> Result<bool> {
        let (Some(vertex), Some(index)) = (pool.vertex_buffer_info(), pool.index_buffer_info())
        else {
            return Ok(false);
        };
        let key = (vertex.0, index.0, tlas);
        if self.bound == Some(key) {
            return Ok(true);
        }
        for (frame, set) in self.sets.iter().enumerate() {
            let mut writer = DescriptorWriter::new(&RAY_SCENE_SET_DESC, *set);
            writer
                .acceleration_structure(0, tlas[frame])
                .buffer(1, vertex.0, 0, vertex.1)
                .buffer(2, index.0, 0, index.1);
            writer.submit(&self.device)?;
        }
        self.bound = Some(key);
        debug!(
            "场景求交描述符集写入: TLAS×{MAX_FRAMES_IN_FLIGHT} + 顶点池 {}B + 索引池 {}B",
            vertex.1, index.1
        );
        Ok(true)
    }

    /// 描述符集是否已写入合法句柄（首帧网格池未就绪时为 `false`，resize 期间保持 `true`）。
    #[must_use]
    pub fn bindings_ready(&self) -> bool {
        self.bound.is_some()
    }

    #[must_use]
    pub fn set(&self, frame: usize) -> DescSet {
        DescSet::new(&RAY_SCENE_SET_DESC, self.sets[frame])
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        SetLayout::new(&RAY_SCENE_SET_DESC, self.layout)
    }
}

impl Drop for RaySceneSet {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device.destroy_descriptor_set_layout(self.layout, None);
        }
    }
}
