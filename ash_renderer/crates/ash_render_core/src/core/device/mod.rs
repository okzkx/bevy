//! 设备级 Vulkan 服务：上下文、交换链、内存契约与 buffer、屏障助手、诊断回读和队列传输，
//! 以及不碰 Vulkan 的槽位账（`slot_allocator`）与采样器键（`sampler`）。

pub mod barrier;
pub mod buffer;
pub mod context;
pub mod one_shot_image;
pub mod one_shot_readback;
pub mod ray_tracing_support;
pub mod sampler;
pub mod slot_allocator;
pub mod swapchain;
pub mod transfer;
