//! buffer 分配与物理形态：用途角色规格、内存契约与类型选择、按契约创建的 buffer，
//! 以及帧环 / 奇偶 / 常驻表这几种物理份数形态。
//!
//! 分两组：`allocation/`（怎么分配：角色 → 内存类型 → 创建 buffer）与 `form/`
//! （分配后有几份、按什么索引取）；`host_read` 横跨两组，统一宿主回读入口。
//! 外部一律以平铺路径导入（`buffer::X`），不直接引用子文件。

mod allocation;
mod form;
mod host_read;

pub use self::allocation::{
    align_up, create_bound_buffer_memory, create_bound_image_memory, take_buffer_alloc_summary,
    BoundMemory, BufferHandle, BufferRole, GpuBuffer, MemoryContract,
};
pub use self::form::{FrameParity, FrameRings, ResidentBuffer, ResidentUsage};
pub use self::host_read::HostRead;
