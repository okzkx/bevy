//! 借来的 buffer 句柄：只包一个 `vk::Buffer`，不拥有、不保证生命周期。
//!
//! 资源持有者（[`GpuBuffer`](super::GpuBuffer) 及其上层的池、表、环）管生命周期；
//! 录制期与每帧装配的资源束只需要一个 `Copy` 句柄，用本类型而不是裸 `vk::Buffer`，
//! 在类型层表达"这是 GPU 侧句柄，不是资源"，并少一处直接暴露 `ash` 的接口。

use ash::vk;

/// 借来的 Vulkan buffer 句柄（Copy）。持有方管生命周期，本类型只负责"用"。
///
/// `Eq` 只比较句柄值：可用作"句柄变了才重建描述符"一类的缓存键（同值即同一 buffer）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BufferHandle(vk::Buffer);

impl BufferHandle {
    /// 由裸句柄包一层。只给持有者（`GpuBuffer`）用，调用方在借出时保证句子有效。
    #[must_use]
    pub(crate) fn new(raw: vk::Buffer) -> Self {
        Self(raw)
    }

    /// 底层句柄。传给 `cmd_*` 类命令时取。
    #[must_use]
    pub fn raw(self) -> vk::Buffer {
        self.0
    }
}
