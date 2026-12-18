//! SSAO 控制面：设置原子写入与 AO 图 1/16 抽样统计/原始导出（零 `serde_json`）。

pub(crate) mod commands;
pub(crate) mod stats;

pub use super::config::SsaoSettingsPatch;
pub use commands::apply_ssao_settings;
pub use stats::{read_ssao_dump, read_ssao_stats};
