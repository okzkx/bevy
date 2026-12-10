//! buffer 分配：用途角色规格、内存契约与类型选择、按契约创建的 buffer 与句柄，
//! 以及构造期"分配 + 绑定"公共件。

mod bound_memory;
mod buffer_handle;
mod buffer_role;
mod gpu_buffer;
mod memory_contract;

pub use self::bound_memory::{create_bound_buffer_memory, create_bound_image_memory, BoundMemory};
pub use self::buffer_handle::BufferHandle;
pub use self::buffer_role::BufferRole;
pub use self::gpu_buffer::{take_buffer_alloc_summary, GpuBuffer};
pub use self::memory_contract::{align_up, MemoryContract};
