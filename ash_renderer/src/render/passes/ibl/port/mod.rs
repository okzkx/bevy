//! 环境光照（IBL）控制面：强类型端口结构 + `PortError`（不含 `serde_json`）。
//!
//! 职责拆分：
//! - `commands.rs`：`ibl_set` 原子校验与写入；
//! - `stats.rs`：`ibl_stats` SH-L2 / 自检 / GlobalProbe / 耗时快照；
//! - `census.rs`：`ibl_census` cubemap / GlobalProbe / DFG LUT 全量读回与统计。

pub(crate) mod census;
pub(crate) mod commands;
pub(crate) mod stats;

pub use census::{read_ibl_census, IblCensusParams, IblCensusSnapshot};
pub use commands::{apply_ibl_settings, IblSetParams, IblSettingsSnapshot};
pub use stats::read_ibl_stats;
