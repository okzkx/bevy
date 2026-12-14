//! 透明层：GPU 侧收集、按深度键排序并组装透明物体间接命令，前向绘制叠加进 HDR 目标。
//!
//! - **九段位置**：② `collect → sort → gather`（计算透明命令）；⑤.5 前向绘制（⑤ 合成与 ④.7 SSR 之后、⑥ Hi-Z 归约之前）。
//! - **输入 / 输出**：读实例表 + 网格池 + 光源分簇集 + 阴影集 + IBL 集 + 不透明深度附件（只测不写）；
//!   alpha 混合输出到 HDR 目标。
//! - **关档策略**：空场或当前帧无透明行时跳过收集/排序与前向录制，零屏障开销。
//!
//! | 文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片与门面重出口 |
//! | `transparent_gpu.rs` | `TransparentStage` / `TransparentGpu` 运行时自治包（初始化 / 清零 / 备料 / 排序快照） |
//! | `transparent_targets.rs` | 每帧槽透明索引列表、深度键、命令环、计数与描述符集 |
//! | `transparent_passes.rs` | `collect` / `sort` / `gather` 三条 compute 管线与帧录制束 |
//! | `transparent_pipeline.rs` | 前向混合绘制图形管线 |

pub mod transparent_gpu;
mod transparent_passes;
mod transparent_pipeline;
mod transparent_targets;

pub use transparent_gpu::{
    read_transparent_row_count, read_transparent_sort_snapshot, TransparentGpu,
    TransparentSortSnapshot, TransparentStage,
};
pub use transparent_passes::TransparentFrame;
pub(crate) use transparent_passes::{
    TRANSPARENT_COLLECT_PIPELINE, TRANSPARENT_GATHER_PIPELINE, TRANSPARENT_SORT_PIPELINE,
};
pub(crate) use transparent_pipeline::TRANSPARENT_FORWARD_PIPELINE;
pub(crate) use transparent_targets::TRANSPARENT_SET_DESC;
