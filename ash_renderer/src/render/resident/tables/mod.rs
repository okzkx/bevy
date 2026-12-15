//! shader 直接读的常驻表（`light_store::LightStore` 是 `LightClusterTable` 的 b1 缓冲字段，
//! 不是表；`light_record` 是与 WGSL 对齐的光源记录契约）。
//!
//! **表（Table）= 一个描述符集里那组 binding 的整体**：一个集 ↔ 一张表。类型自己持有那份
//! `SetLayoutDesc`（layout / pool / set 都归它），负责把全部 binding 建出来、写满；记录
//! 字节布局与 WGSL 对齐。命名一律用**单数** `*Table`——装多少 binding、多少个 buffer
//! 都不改单数，因为它代表的是"一整个集"，不是"一堆表"。
//!
//! - 只占别人集里一个 binding 的类型**不算表**（`light_store::LightStore` 只挂
//!   `light_clusters` 的 b1，已合成进 `LightClusterTable` 当私有字段），它是那张表的
//!   一个字段，不要另起一张表。
//! - pass 内一次性的中间集（bloom / smaa / hiz 等）也不是表，是那条 pass 的资源包。
//!
//! 规范由 `Table` trait 落地：每条 `impl Table` 的 `DESC` 在编译期钉住"表 → 它唯一的
//! 声明"，`registry::tests::every_table_owns_one_registered_set` 再钉住"声明已登记、
//! 且不被两张表共用"。

pub(crate) mod bindless_texture_table;
pub(crate) mod frame_uniform_table;
pub(crate) mod frame_uniforms;
pub(crate) mod instance_records;
pub(crate) mod instance_table;
pub(crate) mod light_record;
pub(crate) mod light_store;
