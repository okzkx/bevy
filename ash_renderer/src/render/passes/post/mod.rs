//! 后处理显示链：自动曝光 → Bloom → 颜色校验采样 → Tonemap/校色到 LDR → SMAA 到 swapchain。
//!
//! - **九段位置**：⑦ Bloom 降/升采样链 + ⑧ 自动曝光 / 颜色校验 / Tonemap / SMAA（⑥ Hi-Z 归约之后、UI 叠画之前）。
//! - **输入 / 输出**：读 G-buffer HDR 目标与各后处理 UBO；经 LDR 中间图输出到 swapchain 呈现目标。
//! - **关档策略**：Bloom / SMAA / ColorScope 各自关档零 dispatch；非 Lambert 调试模式跳过自动曝光并改绑中性倍数 1；
//!   `tonemap == false` 退化为线性钳位直出。
//!
//! | 文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片与门面重出口 |
//! | `post_gpu.rs` | `PostStage` / `PostGpu` 运行时自治包（10 个后链 GPU 资源统一初始化/resize/拆除 + 曝光回读） |
//! | `post_chain.rs` | ⑦⑧ 后链整帧录制束（`PostChainDraw`） |
//! | `bloom.rs` | Bloom 降/升采样目标、管线与参数打包 |
//! | `exposure.rs` | 帧级自动曝光测光/适应目标、管线与中性状态集 |
//! | `color_grading.rs` | 显示域校色设置、预设表、自动白平衡与 UBO 目标 |
//! | `tod_grade.rs` | 按太阳仰角驱动的 TOD 校色关键帧与求值状态 |
//! | `color_scope.rs` | 直方图 / 示波器采样目标、管线与节流回读器 |
//! | `color_scope_port.rs` | 颜色校验对外窄控制面（设置校验 / 快照回读） |
//! | `present_tonemap_pipeline.rs` | HDR → LDR 全屏 tonemap 与校色合成管线 |
//! | `smaa.rs` | LDR 目标、LUT 上传与 SMAA 三段管线 |

pub(crate) mod bloom;
pub(crate) mod color_grading;
pub(crate) mod color_scope;
pub mod color_scope_port;
pub(crate) mod exposure;
pub(crate) mod post_chain;
pub mod post_gpu;
pub(crate) mod present_tonemap_pipeline;
pub(crate) mod smaa;
pub(crate) mod tod_grade;

pub use self::color_scope_port::{
    apply_color_scope_settings, read_color_scope_snapshot, ColorScopeGetParams, ColorScopeSetParams,
};
pub use self::post_gpu::{read_exposure_state, PostGpu, PostStage};
