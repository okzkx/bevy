//! 物理天空：大气散射参数真源（[`SkySettings`]），散射积分在 `shaders/common/sky.wgsl`。
//!
//! - **九段位置**：无独立 GPU pass；参数随帧 UBO 送入 ② IBL 天空捕获与 ⑤ 合成背景分支。
//! - **输入 / 输出**：面板与 BRP `sky_set` 共写 [`SkySettings`]，经 `FrameUniformTable` 写入每帧 UBO。
//! - **关档策略**：`SkySettings::enabled == false` 时背景原样回清屏色、跳过 IBL 捕获（与无天空基线逐位一致）。
//!
//! | 模块 | 职责 |
//! |---|---|
//! | `config/settings.rs` | `SkySettings`、`SKY_PARAM_RANGES` 参数范围真源与背景自报追踪 |
//! | `port.rs` | 强类型窄控制面（原子校验 / 常量天空自检 / `sky_stats`） |

mod config;
mod port;

pub use self::config::{SkyParamRanges, SkySettings, SKY_PARAM_RANGES};
pub use self::port::{
    apply_sky_settings, apply_sky_uniform, read_sky_stats, SkySetParams, SkySettingsSnapshot,
    SkyUniformParams,
};
