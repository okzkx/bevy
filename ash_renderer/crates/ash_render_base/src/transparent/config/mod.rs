//! 透明层配置入口：导出容量常量、跳过门控与 bitonic 排序网络纯函数。

mod bitonic_sort;

pub use self::bitonic_sort::{
    TRANSPARENT_CAPACITY, TRANSPARENT_PUSH_SIZE, TRANSPARENT_SORT_PUSH,
};
pub(crate) use self::bitonic_sort::{bitonic_sequence, transparent_skip_reason};
