//! 设备级 Vulkan 服务：上下文、交换链、内存契约与 buffer、屏障助手、诊断回读和队列传输。

pub(in crate::render) mod barrier;
pub(in crate::render) mod buffer;
pub(in crate::render) mod context;
pub(in crate::render) mod one_shot_readback;
pub(in crate::render) mod ray_tracing_support;
pub(in crate::render) mod swapchain;
pub(in crate::render) mod transfer;
