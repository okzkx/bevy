//! UI 顶点环：每帧槽一对固定容量顶点/索引映射缓冲（`BufferRole::DynamicDraw`）及 epaint 顶点镜像 [`UiVertex`]。
//! 本结构由 [`super::super::OverlayGpu`] 独占持有，不单独作为 ECS 资源。

use crate::common::error::Result;
use crate::render::core::device::buffer::{BufferHandle, BufferRole, GpuBuffer};
use crate::render::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};

use super::super::passes::overlay_pipeline::UI_VERTEX_STRIDE;

/// 单槽 UI 顶点容量（个数；×20B = 1.25MB/槽）。
const UI_VERTEX_CAPACITY: usize = 64 * 1024;
/// 单槽 UI 索引容量（个数；×4B = 384KB/槽）。
const UI_INDEX_CAPACITY: usize = 96 * 1024;

/// epaint 顶点的 Rust 镜像，与 `overlay_draw.wgsl` 顶点输入一致（pos vec2f + uv vec2f + color 4×u8，20B 步长）。
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct UiVertex {
    pub(crate) pos: [f32; 2],
    pub(crate) uv: [f32; 2],
    /// gamma 域预乘 sRGBA，Color32 字节原样传给 GPU。
    pub(crate) color: [u8; 4],
}

const _: () = assert!(std::mem::size_of::<UiVertex>() == UI_VERTEX_STRIDE as usize);

/// 每帧槽一对动态顶点/索引缓冲（由 `OverlayGpu` 独占）。
pub(crate) struct UiVertexRing {
    slots: Vec<UiRingSlot>,
}

struct UiRingSlot {
    vertex: GpuBuffer,
    index: GpuBuffer,
}

impl UiVertexRing {
    /// 建环：每帧槽一对动态顶点/索引缓冲（创建失败全有或全无）。
    ///
    /// # Errors
    /// 任一缓冲创建/分配/绑定/映射失败。
    pub(crate) fn new(ctx: &Context) -> Result<Self> {
        let mut slots = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT);
        for _ in 0..MAX_FRAMES_IN_FLIGHT {
            slots.push(UiRingSlot {
                vertex: GpuBuffer::create(
                    &ctx.device,
                    ctx.memory_contract(),
                    (UI_VERTEX_CAPACITY * std::mem::size_of::<UiVertex>()) as u64,
                    BufferRole::DynamicDraw,
                )?,
                index: GpuBuffer::create(
                    &ctx.device,
                    ctx.memory_contract(),
                    (UI_INDEX_CAPACITY * std::mem::size_of::<u32>()) as u64,
                    BufferRole::DynamicDraw,
                )?,
            });
        }
        Ok(Self { slots })
    }

    #[must_use]
    pub(crate) fn buffers(&self, slot: usize) -> (BufferHandle, BufferHandle) {
        let s = &self.slots[slot];
        (s.vertex.buffer(), s.index.buffer())
    }

    /// 写本帧槽：整帧 UI 顶点/索引从头直写（offset 0）。调用方须先确认容量与帧槽 fence。
    pub(crate) fn write(
        &mut self,
        slot: usize,
        vertices: &[UiVertex],
        indices: &[u32],
    ) -> Result<()> {
        let vbytes = unsafe {
            std::slice::from_raw_parts(vertices.as_ptr().cast(), std::mem::size_of_val(vertices))
        };
        let ibytes = unsafe {
            std::slice::from_raw_parts(indices.as_ptr().cast(), std::mem::size_of_val(indices))
        };
        let s = &mut self.slots[slot];
        s.vertex.write(0, vbytes)?;
        s.index.write(0, ibytes)
    }

    #[must_use]
    pub(crate) fn vertex_capacity(&self) -> usize {
        UI_VERTEX_CAPACITY
    }

    #[must_use]
    pub(crate) fn index_capacity(&self) -> usize {
        UI_INDEX_CAPACITY
    }
}
