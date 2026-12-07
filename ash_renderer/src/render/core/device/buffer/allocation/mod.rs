//! buffer 分配：用途角色规格、内存契约与类型选择、按契约创建的 buffer 与句柄。

mod buffer_handle;
mod buffer_role;
mod gpu_buffer;
mod memory_contract;

pub use self::buffer_handle::BufferHandle;
pub use self::buffer_role::BufferRole;
pub use self::gpu_buffer::GpuBuffer;
pub use self::memory_contract::{align_up, MemoryContract};
