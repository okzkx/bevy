//! 透明层控制面：强类型排序快照与透明行计数回读（基于最近已提交槽与 `one_shot_readback`）。

pub mod transparent_port;

pub use self::transparent_port::{
    read_transparent_row_count, read_transparent_sort_snapshot, TransparentSortSnapshot,
};
