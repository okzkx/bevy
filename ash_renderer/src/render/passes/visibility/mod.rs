//! GPU 驱动的可见性链：四层自治包（配置 → 资源 → 执行 → 控制面），涵盖视锥剔除、
//! Hi-Z 遮挡剔除、LOD 选档、间接绘制命令组装与 Hi-Z 深度归约。
//!
//! - **九段位置**：② 前置计算（`frustum_cull → hiz_occlusion → lod_select → build_indirect`）；
//!   ⑥ Hi-Z 深度归约（⑤.5 透明前向之后，供两帧后遮挡测试采样）。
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
    aabb_screen_rect, aabb_visible, frustum_planes, lod_raw_level, CullDiagnostics, CullSettings,
    IndirectStats, LodDiagnostics, LodSettings, OcclusionDiagnostics, OcclusionFallback,
    OcclusionGate, OcclusionSettings, OcclusionVerdict,
};
pub use self::passes::{
    CullDraw, HizFrameDraw, IndirectDraw, LodDraw, OcclusionDraw, VisibilityDiagnosticsMut,
    VisibilityPrepareInput, VisibilityPrepared,
};
pub(crate) use self::passes::{
    BUILD_INDIRECT_PIPELINE, CULL_PIPELINE, HIZ_DOWNSAMPLE_PIPELINE, LOD_SELECT_PIPELINE,
    OCCLUSION_PIPELINE,
};
pub use self::port::{
    apply_lod_params, decode_lod_gap_bits, probe_occlusion_entries, read_cull_and_occlusion_marks,
    read_hiz_census, read_lod_census, sample_cull_visible_count, CullMarksSnapshot, LodCensusInput,
    LodCensusRow, LodCensusSnapshot, OcclusionProbeInput, OcclusionProbeOutput,
};
pub use self::resources::HizCensus;
pub(crate) use self::resources::{HIZ_OCCLUSION_SET_DESC, HIZ_REDUCE_SET_DESC};
pub use self::visibility_gpu::{VisibilityGpu, VisibilityStage};
