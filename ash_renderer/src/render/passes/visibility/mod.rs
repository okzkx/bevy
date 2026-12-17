//! GPU 驱动的可见性链：四层自治包（配置 → 资源 → 执行 → 控制面），涵盖视锥剔除、
//! Hi-Z 遮挡剔除、LOD 选档、间接绘制命令组装与 Hi-Z 深度归约。
//!
//! - **三层归属**：层 1 · 骨架核心（GPU-driven 裁剪与间接命令主干）。
//! - **帧阶段位置**：② 前置计算（`frustum_cull → hiz_occlusion → lod_select → build_indirect`）；
//!   ⑧ Hi-Z 深度金字塔归约（⑦ 透明前向之后、⑨ 后处理之前，供下帧遮挡与 SSR 采样）。
//! - **输入 / 输出**：读实例表 + 帧 UBO + 上帧 Hi-Z 金字塔；写 b3/b6/b8 可见性环、b5 间接命令环与本帧 Hi-Z 金字塔。
//! - **关档策略**：剔除 / 遮挡 / LOD 各自关档由 GPU 填全可见或最细档；空场跳过全部 dispatch。
//! - **对外稳定契约**：通过 `pub(crate) use self::config::cull;` 稳定提供
//!   `visibility::cull::{frustum_planes, aabb_visible}` 给 `passes/shadow`。
//!
//! | 目录/文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片与窄门面重出口 |
//! | `visibility_gpu.rs` | `VisibilityStage` / `VisibilityGpu` 运行时自治包（五条 compute 管线 + Hi-Z 金字塔 / `on_submitted`） |
//! | `config/` | 剔除/遮挡/LOD/Indirect 设置、诊断账面、`OcclusionGate`、统一 `OcclusionVerdict` 与 CPU 参照纯函数 |
//! | `resources/` | `HizPyramid` 目标/视图/描述符集与提交态记账 |
//! | `passes/` | 五条 compute pass 录制束与 `HizFrameDraw` |
//! | `port/` | 对外类型化控制面（`cull_port` / `hiz_port` 按 mip 缓存探针 / `lod_port`） |

pub mod config;
pub mod passes;
pub mod port;
pub mod resources;
pub mod visibility_gpu;

// 兼容 `passes/shadow/config/cascades.rs` 的稳定契约路径 `visibility::cull::{frustum_planes, aabb_visible}`。
pub(crate) use self::config::cull;

pub use self::config::{
    CullDiagnostics, CullSettings, IndirectStats, LodDiagnostics, LodSettings,
    OcclusionDiagnostics, OcclusionFallback, OcclusionSettings,
};
pub use self::passes::{
    CullDraw, HizFrameDraw, IndirectDraw, LodDraw, OcclusionDraw, SlotVisibilityDiag,
    VisibilityDiagnosticsMut, VisibilityPrepareInput, VisibilityPrepared,
};
pub(crate) use self::passes::{
    BUILD_INDIRECT_PIPELINE, CULL_PIPELINE, HIZ_DOWNSAMPLE_PIPELINE, LOD_SELECT_PIPELINE,
    OCCLUSION_PIPELINE,
};
pub(crate) use self::resources::{HIZ_OCCLUSION_SET_DESC, HIZ_REDUCE_SET_DESC};
pub use self::visibility_gpu::{VisibilityGpu, VisibilityStage};

use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayoutDesc;

pub(crate) const PIPELINES: &[&PipelineDesc] = &[
    &CULL_PIPELINE,
    &BUILD_INDIRECT_PIPELINE,
    &OCCLUSION_PIPELINE,
    &LOD_SELECT_PIPELINE,
    &HIZ_DOWNSAMPLE_PIPELINE,
];

pub(crate) const SET_LAYOUTS: &[&SetLayoutDesc] = &[&HIZ_REDUCE_SET_DESC, &HIZ_OCCLUSION_SET_DESC];
