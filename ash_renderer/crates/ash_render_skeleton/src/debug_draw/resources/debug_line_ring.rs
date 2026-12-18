//! 3D 调试线框动态顶点环：每帧槽一份 `BufferRole::DynamicDraw` 映射缓冲，
//! 仅在首次真正开启绘制时由 `DebugDrawGpu` 懒分配（默认关闭时零显存占用）。

use ash_render_core::error::Result;
use ash_render_core::core::device::buffer::{BufferHandle, BufferRole, GpuBuffer};
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};

use super::super::config::{DebugLineVertex, DEBUG_LINE_VERTEX_CAPACITY};

/// 每帧槽一份的 3D 线框动态顶点缓冲环。
pub(crate) struct DebugLineRing {
    slots: Vec<GpuBuffer>,
    bytes_total: u64,
}

impl DebugLineRing {
    /// 建环：每帧槽一份 `DEBUG_LINE_VERTEX_CAPACITY × 16B`（1.0 MiB/槽）。
    ///
    /// # Errors
    /// 任一缓冲创建/分配/绑定/映射失败。
    pub(crate) fn new(ctx: &Context) -> Result<Self> {
        let per_slot = (DEBUG_LINE_VERTEX_CAPACITY * std::mem::size_of::<DebugLineVertex>()) as u64;
        let mut slots = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT);
        for _ in 0..MAX_FRAMES_IN_FLIGHT {
            slots.push(GpuBuffer::create(
                &ctx.device,
                ctx.memory_contract(),
                per_slot,
                BufferRole::DynamicDraw,
            )?);
        }
        Ok(Self {
            slots,
            bytes_total: per_slot * (MAX_FRAMES_IN_FLIGHT as u64),
        })
    }

    #[must_use]
    pub(crate) fn buffer(&self, slot: usize) -> BufferHandle {
        self.slots[slot].buffer()
    }

    #[must_use]
    pub(crate) fn bytes_total(&self) -> u64 {
        self.bytes_total
    }

    /// 写本帧槽顶点（调用前须确保本槽 fence 已等完且顶点数不超过容量）。
    pub(crate) fn write(&mut self, slot: usize, vertices: &[DebugLineVertex]) -> Result<()> {
        if vertices.is_empty() {
            return Ok(());
        }
        let count = vertices.len().min(DEBUG_LINE_VERTEX_CAPACITY);
        let bytes = unsafe {
            std::slice::from_raw_parts(
                vertices.as_ptr().cast::<u8>(),
                count * std::mem::size_of::<DebugLineVertex>(),
            )
        };
        self.slots[slot].write(0, bytes)
    }
}
