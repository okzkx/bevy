//! 聚类光照资源层：[`LightClusterTable`]（分簇网格/显存列表与计数/描述符集）与
//! [`LightStore`]（局部点光/聚光常驻存储）。

pub mod cluster_table;
pub mod light_store;

pub use self::cluster_table::LightClusterTable;
pub(crate) use self::cluster_table::LIGHT_CLUSTER_SET_DESC;
