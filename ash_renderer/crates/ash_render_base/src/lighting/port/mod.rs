//! 聚类光照控制面：纯强类型 Rust 结构 + [`PortError`]（零 `serde_json` 依赖），
//! 收口局部光源增删改/读数（[`light_commands`]）与分簇计数对照（[`cluster_census`]）。

pub mod cluster_census;
pub mod light_commands;

pub use self::cluster_census::{read_cluster_census, ClusterCensusSnapshot, ClusterMismatch};
pub use self::light_commands::{
    local_light_sphere, read_light_stats, remove_light_port, spawn_light_port, update_light_port,
    LightEntrySnapshot, LightParams, LightRemoveResult, LightSpawnResult, LightStatsSnapshot,
    LightUpdateParams, LightUpdateResult,
};
