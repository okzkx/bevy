//! 物理天空：大气散射参数真源（[`SkySettings`]），散射积分在 `shaders/common/lighting/sky.wgsl`。
//!
//! - **三层归属**：层 2 · 特性层（物理天空参数与背景上游，与 IBL 协同）。
//! - **帧阶段位置**：无独立 GPU pass；参数随帧 UBO 送入 ② IBL 天空捕获与 ⑥ 主着色合成背景分支。
//! - **输入 / 输出**：面板与 BRP `sky_set` 共写 [`SkySettings`]，经 `FrameUniformTable` 写入每帧 UBO。
//! - **关档策略**：`SkySettings::enabled == false` 时背景原样回清屏色、跳过 IBL 捕获（与无天空基线逐位一致）。
//!
//! | 模块 | 职责 |
//! |---|---|
//! | `config/settings.rs` | `SkySettings`、`SKY_PARAM_RANGES` 参数范围真源与背景自报追踪 |
//! | `port.rs` | 强类型窄控制面（原子校验 / 常量天空自检 / `sky_stats`） |

mod config;
pub mod port;

pub use self::config::{SkySettings, SKY_PARAM_RANGES};
