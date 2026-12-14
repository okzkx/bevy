//! 延迟光照与光源分簇（Clustered Lighting + Deferred Composite）。
//!
//! - **九段位置**：② `cluster_build`（计算各视锥簇光源列表）；⑤ `composite`（全屏合成 G-buffer → HDR）。
//! - **输入 / 输出**：读帧 UBO + G-buffer 采样集 + 光源分簇集 + 阴影集 + IBL 集 + SCGI 辐照度 + SSAO 集；
//!   写 HDR 颜色目标。
//! - **关档策略**：主合成段恒录；空场（`indirect_count == 0`）跳过 `cluster_build` dispatch，
//!   各可选环境/阴影/AO/GI 项按各自开关与恒绑集在着色器内平滑退化。
//!
//! | 文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片与门面重出口 |
//! | `lighting_gpu.rs` | `LightingStage` / `LightingGpu` 运行时自治包（初始化 / resize / cluster 备料） |
//! | `cluster.rs` | `LightClusterTable` 光源常驻表、分簇网格与 `ClusterBuildPass` |
//! | `cluster_port.rs` | 对外窄控制面（光源增删改 / `light_stats` / `cluster_census`） |
//! | `composite_pipeline.rs` | 延迟光照全屏合成图形管线 |

pub(crate) mod cluster;
pub mod cluster_port;
pub(crate) mod composite_pipeline;
pub mod lighting_gpu;

pub use self::cluster_port::{
    read_cluster_census, read_light_stats, remove_light_port, spawn_light_port, update_light_port,
    LightParams, LightUpdateParams,
};
pub use self::lighting_gpu::{LightingGpu, LightingStage};
