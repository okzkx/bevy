//! 表（Table）：**一个描述符集里那组 binding 的整体**。
//!
//! 判据只有一条：该类型自己声明并持有这份 [`SetLayoutDesc`]（layout / pool / set 都归它），
//! 负责把这个集的全部 binding 建出来、写满。**一个集 ↔ 一张表**，表就是"资源族"的粒度。
//!
//! 命名与归并规则：
//! - 满足上述判据的资源族用 `*Table` 并且是**单数**——它代表"一整个集"，不是"一堆表"。
//!   装了很多 binding、很多 buffer 也不改单数。
//! - 只借用别人集里某个 binding 的类型**不算表**（例：光源环挂在 `light_clusters` 的 b1 上）。
//!   它是那张表的一个字段，应合成进表的内部，而不是自己另起一张表。
//! - 范围只到常驻表家族。pass 内一次性的中间集（bloom / smaa / hiz 等）不是表，
//!   是那条 pass 的资源包，不实现本 trait。
//!
//! 编译期钉住"表 → 它唯一的声明"；`layout_contract_tests` 再钉住"声明已登记、
//! 且不被两张表共用"。

use super::set_layout::SetLayoutDesc;

pub(crate) trait Table {
    /// 本表整体占据的集声明；必须与 `ALL_SETS` 登记的是**同一份**（指针相等），不是同名。
    const DESC: &'static SetLayoutDesc;
}
