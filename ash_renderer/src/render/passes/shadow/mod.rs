//! 级联阴影：CPU 算级联矩阵（`shadow_cascades`），GPU 组装每级阴影命令（`shadow_build`），
//! 再画进四张阴影深度图（`shadow_map`）；`shadow_frame` 把两段与恒绑资源收成一帧的录制束。

pub(crate) mod shadow_build;
pub(crate) mod shadow_cascades;
pub(crate) mod shadow_frame;
pub mod shadow_gpu;
pub(crate) mod shadow_map;
pub mod shadow_port;

pub use self::shadow_gpu::{ShadowGpu, ShadowStage};
pub use self::shadow_port::{
    apply_shadow_compact, apply_shadow_enabled, read_shadow_stats, ShadowCascadeStats,
    ShadowSlotStats, ShadowStatsSnapshot,
};
