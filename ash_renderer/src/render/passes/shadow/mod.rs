//! 级联方向光阴影（CSM）：四级联矩阵计算、GPU 阴影间接命令组装与阴影深度渲染。
//!
//! - **九段位置**：② `shadow_build`（组装四级联阴影 indirect 命令）；③ `shadow_depth`（渲染四张阴影深度图，④ G-buffer 之前）。
//! - **输入 / 输出**：读实例表（`shadow_marks` + 粗一档 LOD）+ 网格池 + 级联 UBO；写四张级联深度图，
//!   经恒绑 `SHADOW_SET_DESC` 供 ⑤ 合成、④.5 GI 与 ⑤.5 透明层采样。
//! - **关档策略**：`ShadowSettings::enabled == false` 或空场时跳过命令组装与深度渲染，
//!   描述符集与阴影图布局屏障恒录，着色器内阴影因子恒 1.0。
//!
//! | 文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片与门面重出口 |
//! | `shadow_gpu.rs` | `ShadowStage` / `ShadowGpu` 运行时自治包（初始化 / 帧槽 UBO / 备料） |
//! | `shadow_port.rs` | 对外窄控制面（开关 / 紧缩 / `shadow_stats` 回读） |
//! | `shadow_cascades.rs` | `ShadowSettings`、四级联切分矩阵与 UBO 打包 |
//! | `shadow_build.rs` | 每级联阴影间接命令组装 compute 管线 |
//! | `shadow_map.rs` | 四级联阴影深度图目标、描述符集与深度写入图形管线 |
//! | `shadow_frame.rs` | 一帧阴影两段录制束 |

pub(crate) mod shadow_build;
pub(crate) mod shadow_cascades;
pub(crate) mod shadow_frame;
pub mod shadow_gpu;
pub(crate) mod shadow_map;
pub mod shadow_port;

pub use self::shadow_gpu::{ShadowGpu, ShadowStage};
pub use self::shadow_port::{
    apply_shadow_compact, apply_shadow_enabled, apply_shadow_settings, read_shadow_stats,
    ShadowCascadeStats, ShadowSetParams, ShadowSetResult, ShadowSlotStats, ShadowStatsSnapshot,
};
