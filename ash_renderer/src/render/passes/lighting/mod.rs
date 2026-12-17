//! 延迟光照与光源分簇（Clustered Lighting + Deferred Composite，四层自治包）。
//!
//! - **三层归属**：层 1 · 骨架核心（⑥ 延迟合成壳）+ 层 2 · 皮肤（② 光源分簇与多光源着色计算）。
//! - **帧阶段位置**：② 前置计算 `cluster_build`（计算视锥簇光源列表）；⑥ 主着色合成 `composite`（全屏合成 G-buffer → HDR）。
//! - **输入 / 输出**：读帧 UBO + G-buffer 采样集 + 光源分簇集 + 阴影集 + IBL 集 + SCGI 辐照度 + SSAO 集 + 屏幕阴影遮罩；
//!   写 HDR 颜色目标。
//! - **关档策略**：主合成段恒录；空场（`indirect_count == 0`）跳过 `cluster_build` dispatch，
//!   各可选环境/阴影/AO/GI 项按各自开关与恒绑集在着色器内平滑退化。
//! - **对外稳定契约**：通过 `pub(crate) mod cluster` 兼容 `passes/gi`、`passes/transparent` 与 `registry` 既有路径。
//!
//! | 目录/文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片与窄门面重出口 |
//! | `lighting_gpu.rs` | `LightingStage` / `LightingGpu` 运行时自治包（初始化 / resize / `write_slot` / `on_submitted`） |
//! | `config/` | 分簇网格纯数学、CPU 参照求交与 `ClusterParams` 打包 |
//! | `resources/` | `LightClusterTable`（`lists`/`counts` 均驻留显存）与 `LightStore` 局部光源常驻存储 |
//! | `passes/` | `ClusterBuildPass` 与 `CompositePipeline` |
//! | `port/` | 对外控制面（光源增删改 / `light_stats` / `cluster_census`） |

pub mod config;
pub mod lighting_gpu;
pub mod passes;
pub mod port;
pub mod resources;

/// 稳定兼容门面：供 `passes/gi`、`passes/transparent` 与 `registry` 按既有路径引用。
pub(crate) mod cluster {
    pub use super::passes::{ClusterBuildDraw, ClusterFrameDraw};
    pub(crate) use super::passes::cluster_build::CLUSTER_BUILD_PIPELINE;
    pub use super::resources::LightClusterTable;
    pub(crate) use super::resources::LIGHT_CLUSTER_SET_DESC;
}

pub(crate) use self::passes::composite_pipeline;

pub use self::lighting_gpu::{LightingGpu, LightingStage};

use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayoutDesc;

pub(crate) const PIPELINES: &[&PipelineDesc] = &[
    &composite_pipeline::GBUFFER_COMPOSITE_PIPELINE,
    &cluster::CLUSTER_BUILD_PIPELINE,
];
pub(crate) const SET_LAYOUTS: &[&SetLayoutDesc] = &[&cluster::LIGHT_CLUSTER_SET_DESC];
