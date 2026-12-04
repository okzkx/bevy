//! 内存契约：buffer 用途角色的规格、设备内存事实与类型选择、按契约创建的 buffer。
//! 内存类型、usage、绑定与对齐的规则只在这里定，池、缓存和上传器只引用。
//!
//! 一类型一文件：`GpuBuffer` / `BufferHandle` / `RoleSpec` / `MemoryContract` /
//! `FrameRings` / `FrameParity` / `ResidentBuffer` / `ResidentUsage` / `HostRead` 各占一个
//! 子文件，本 `mod.rs` 统一以平铺路径导出（`memory::X`）；`RoleSpec` 只经
//! `BufferRole::spec` 的返回值出现，不单独导出。

mod buffer_handle;
mod contract;
mod frame_parity;
mod frame_rings;
mod gpu_buffer;
mod host_read;
mod resident_buffer;
mod resident_usage;
mod role;

pub use self::buffer_handle::BufferHandle;
pub use self::contract::{align_up, MemoryContract};
pub use self::frame_parity::FrameParity;
pub use self::frame_rings::FrameRings;
pub use self::gpu_buffer::GpuBuffer;
pub use self::host_read::HostRead;
pub use self::resident_buffer::ResidentBuffer;
pub use self::resident_usage::ResidentUsage;
pub use self::role::BufferRole;
