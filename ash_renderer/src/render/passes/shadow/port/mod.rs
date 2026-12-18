//! 阴影对外控制面：BRP 命令写口与按需回读统计（零硬编码 UBO 偏移）。

pub mod commands;
pub mod stats;

pub use self::commands::{
    apply_shadow_compact, apply_shadow_enabled, apply_shadow_settings, ShadowSetParams,
    ShadowSetResult,
};
pub use self::stats::{
    read_shadow_stats, ui_snapshot, ShadowCascadeStats, ShadowSlotStats, ShadowStatsSnapshot,
};
