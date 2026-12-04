//! 描述符集布局声明：每个资源族用一份静态 [`SetLayoutDesc`] 写清自己的 binding 表
//!（编号、描述符种类、数量、可见阶段、binding 旗标、布局旗标），统一由
//! [`SetLayoutDesc::create`] 建成 Vulkan 布局。同一份声明还是管线组装 pipeline layout
//! 和 shader ABI 对账的依据（见 `pipeline_layout`）。
//!
//! 布局句柄归声明它的资源族持有和销毁；管线通过 [`SetLayouts`] 按声明取句柄。
//!
//! 一类型一文件：`DescKind` / `BindingDesc` / `SetLayoutDesc` / `SetLayout` / `DescSet` /
//! `SetLayouts` 各占一个子文件，本 `mod.rs` 统一重导出，旧导入路径
//! `core::binding::set_layout::X` 保持不变。

mod binding_desc;
mod desc_kind;
mod desc_set;
mod set_layout_desc;
mod set_layout_handle;
mod set_layouts;

pub use self::binding_desc::BindingDesc;
pub use self::desc_kind::DescKind;
pub use self::desc_set::DescSet;
pub use self::set_layout_desc::SetLayoutDesc;
pub use self::set_layout_handle::SetLayout;
pub use self::set_layouts::SetLayouts;

pub(crate) use self::binding_desc::stages;
pub(crate) use self::desc_set::assert_set_sequence;
pub(crate) use self::set_layout_desc::merged_pool_sizes;
