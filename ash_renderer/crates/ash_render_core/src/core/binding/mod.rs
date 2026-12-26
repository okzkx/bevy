//! 绑定契约：描述符集布局声明、shader ABI 表、管线布局配方。声明 → 与 shader 对账 →
//! 创建 Vulkan 布局与 shader module 都在这里；另有只含 storage buffer 的描述符集分配。

pub mod descriptor_pool;
pub mod descriptor_writer;
pub mod owned_set_group;
pub mod pipeline_layout;
pub mod set_layout;
pub mod shader_abi;
pub mod shader_dependency_graph;
pub mod shader_library;
pub mod shared_layouts;
pub mod storage_sets;
pub mod table;
