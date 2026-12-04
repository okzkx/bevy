//! buffer 分配：用途角色规格、内存契约与类型选择、按契约创建的 buffer 与句柄。

mod contract;
mod gpu_buffer;
mod handle;
mod role;

pub use self::contract::{align_up, MemoryContract};
pub use self::gpu_buffer::GpuBuffer;
pub use self::handle::BufferHandle;
pub use self::role::BufferRole;
