//! 透明层（四层自治包）：GPU 侧收集、按深度键 bitonic 排序并组装透明物体间接命令，
//! 前向混合绘制叠加进 HDR 目标。
//!
//! - **三层归属**：层 1 · 骨架核心（基础透明前向通道）。
//! - **帧阶段位置**：① `t_keys`/`t_count` 预填；② `collect → sort → gather`（前置计算）；
//!   ⑦ 透明前向绘制（`[挂点 PostOpaqueAtmosphere]` 之后、`[挂点 PostTransparent]` 与 ⑧ Hi-Z 归约之前）。
//! - **输入 / 输出**：读实例表 + 网格池 + 光源分簇集 + 阴影集 + IBL 集 + 不透明深度附件（只测不写，结束即归还只读）；
//!   alpha 混合输出到 HDR 目标。
//! - **关档策略**：空场或当前帧无透明材质行时跳过全部排序、填充与前向 pass，零屏障开销。
//!
//! | 目录/文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片与窄门面重出口 |
//! | `transparent_gpu.rs` | `TransparentStage` / `TransparentGpu` 运行时自治包（初始化 / 备料 / `on_submitted`） |
//! | `config/` | 透明行容量常量、bitonic `(k, j)` 序列生成与排序网络单测 |
//! | `resources/` | `TransparentTargets`（索引/键/命令/计数全驻留 `DEVICE_LOCAL`） |
//! | `passes/` | `collect`/`sort`/`gather` 三条 compute 管线、`TransparentPipeline` 与 `TransparentFrame` |
//! | `port/` | `transparent_port` 强类型排序快照与透明行计数同步安全回读 |

pub mod config;
pub mod passes;
pub mod port;
pub mod resources;
pub mod transparent_gpu;

pub use self::passes::TransparentFrame;
pub(crate) use self::passes::{
    TransparentForwardTargets, TRANSPARENT_COLLECT_PIPELINE, TRANSPARENT_FORWARD_PIPELINE,
    TRANSPARENT_GATHER_PIPELINE, TRANSPARENT_SORT_PIPELINE,
};
pub(crate) use self::resources::TRANSPARENT_SET_DESC;
pub use self::transparent_gpu::{TransparentGpu, TransparentStage};

use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayoutDesc;

pub(crate) const PIPELINES: &[&PipelineDesc] = &[
    &TRANSPARENT_FORWARD_PIPELINE,
    &TRANSPARENT_COLLECT_PIPELINE,
    &TRANSPARENT_SORT_PIPELINE,
    &TRANSPARENT_GATHER_PIPELINE,
];
pub(crate) const SET_LAYOUTS: &[&SetLayoutDesc] = &[&TRANSPARENT_SET_DESC];
