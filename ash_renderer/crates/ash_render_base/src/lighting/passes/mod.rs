//! 聚类光照执行层：`cluster_build` compute pass 与 `gbuffer_composite` 全屏合成管线。

pub mod cluster_build;
pub mod composite_pipeline;

pub use self::cluster_build::{ClusterBuildDraw, ClusterBuildPass, ClusterFrameDraw};
pub use self::composite_pipeline::CompositePipeline;
