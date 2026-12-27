//! GI 对外控制面（供 `remote/features/gi.rs` 协议壳调用）：
//! - [`commands`]：`gi_set` 参数校验、档位同步与关态规格重建；
//! - [`stats`]：`gi_stats` / `scgi_stats` / `scgi_low_probe`；
//! - [`census`]：`gi_census`；
//! - [`estimate_probe`]：`gi_estimate_probe`。

pub mod census;
pub mod commands;
pub mod estimate_probe;
pub mod stats;

pub use census::{read_gi_census, GiCensusParams};
pub use commands::{apply_gi_settings, settings_json, GiSetParams};
pub use estimate_probe::{read_gi_estimate_probe, GiEstimateProbeParams};
pub use stats::{
    camera_sky_openness, read_gi_stats, read_scgi_low_probe, read_scgi_stats, ui_snapshot,
    GiUiSnapshot, ScgiLowProbeParams, ScgiStatsParams,
};
