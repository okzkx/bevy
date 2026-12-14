//! GPU 驱动的可见性链：视锥剔除、Hi-Z 遮挡剔除、LOD 选档与间接绘制命令组装。
//!
//! - **九段位置**：② 前置计算（`frustum_cull → hiz_occlusion → lod_select → build_indirect`）；
//!   ⑥ Hi-Z 深度归约（⑤.5 透明前向之后，供两帧后遮挡测试采样）。
//! - **输入 / 输出**：读实例表对象缓冲 + 两帧前 Hi-Z 金字塔；写主视图/阴影可见标记、LOD 档位环与
//!   `indirect` 命令环，驱动 ④ G-buffer 一次 `cmd_draw_indexed_indirect`。
//! - **关档策略**：视锥/遮挡/LOD 各自开关关闭时跳过对应 compute dispatch 并由宿主按全可见/最细档填充对应环，
//!   下游 indirect 与绘制链无缝衔接；空场整段跳过。
//!
//! | 文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片与门面重出口 |
//! | `visibility_gpu.rs` | `VisibilityStage` / `VisibilityGpu` 运行时自治包（四条 compute 管线 + Hi-Z 金字塔 / resize / `on_submitted`） |
//! | `visibility_port.rs` | 对外窄控制面（剔除/遮挡标记读回 / Hi-Z 统计与探针 / LOD 对照与参数校验 / 缺口位图解码） |
//! | `cull.rs` | 视锥六平面提取、`CullSettings`、`CullDiagnostics` 与 `CullPass` |
//! | `occlusion.rs` | AABB 投屏、`OcclusionSettings`、`OcclusionDiagnostics` 与 `OcclusionPass` |
//! | `hiz.rs` / `hiz_frame.rs` | reverse-Z Hi-Z 金字塔归约链、warmup 记账与录制束 |
//! | `lod.rs` | 像素投影尺寸选档、迟滞纯函数、`LodSettings`、`LodDiagnostics` 与 `LodPass` |
//! | `indirect.rs` | `IndirectStats` 与 `IndirectPass` 命令组装管线 |

pub(crate) mod cull;
pub(crate) mod hiz;
pub(crate) mod hiz_frame;
pub(crate) mod indirect;
pub(crate) mod lod;
pub(crate) mod occlusion;
pub(crate) mod visibility_gpu;
pub(crate) mod visibility_port;

pub use visibility_gpu::{VisibilityGpu, VisibilityStage};
pub use visibility_port::{
    apply_lod_params, decode_lod_gap_bits, probe_occlusion_entries, read_cull_and_occlusion_marks,
    read_hiz_census, read_lod_census, CullMarksSnapshot, LodCensusInput, LodCensusRow,
    LodCensusSnapshot, OcclusionProbeInput, OcclusionProbeOutput,
};
