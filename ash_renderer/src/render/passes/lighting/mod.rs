//! 光照：光源分簇，以及把 G-buffer、光源分簇和阴影合成成 HDR 光照的合成管线。

pub(crate) mod cluster;
pub mod cluster_port;
pub(crate) mod composite_pipeline;
pub mod lighting_gpu;

pub use self::cluster_port::{
    read_cluster_census, read_light_stats, remove_light_port, spawn_light_port, update_light_port,
    LightParams, LightUpdateParams,
};
pub use self::lighting_gpu::{LightingGpu, LightingStage};
