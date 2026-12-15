//! 聚类光照配置与纯数学层：分簇网格维度、指数视深切片、CPU 参照求交与 UBO 打包。

pub mod cluster_grid;

pub use self::cluster_grid::{
    cluster_grid, cluster_reference, pack_cluster_uniforms, ClusterGrid, CLUSTER_RECORD_SIZE,
    CLUSTER_TILE_SIZE, CLUSTER_UNIFORM_SIZE, MAX_PER_CLUSTER,
};
