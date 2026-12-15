//! 屏幕空间反射控制面：强类型设置写与统计读回（零 `serde_json`）。

pub(crate) mod commands;
pub(crate) mod stats;

pub use commands::{apply_ssr_settings, SsrSetParams};
pub use stats::{read_ssr_stats, SsrStatsParams};
