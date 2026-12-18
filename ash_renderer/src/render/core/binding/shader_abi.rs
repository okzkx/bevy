//! 着色器反射 ABI 基础数据类型：描述入口实际读写到的 `@group/@binding` 资源种类与数组形态。

use super::set_layout::DescKind;

/// shader 侧的数组形状。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArrayShape {
    /// 非数组。
    Single,
    /// `binding_array<T>`（长度在运行期定；定长 binding_array 未接入，反射遇到即报错）。
    Runtime,
}

/// 入口用到的一个资源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResourceUse {
    pub set: u32,
    pub binding: u32,
    pub kind: DescKind,
    pub array: ArrayShape,
}
