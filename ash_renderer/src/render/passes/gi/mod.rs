//! 表面缓存全局光照（SCGI）：四层分层架构（配置 → 资源 → 执行 → 控制面）。
//!
//! - **九段位置**：④.5（G-buffer 转只读之后、④.6 SSAO 与 ⑤ 合成之前）；调试视图挂 ⑧（SMAA 前 LDR 目标上）。
//! - **关档策略**：`GiSettings::enabled == false` 时不录任何 dispatch 与调试视图，合成回 IBL 基线；
//!   静态收敛冻结帧跳过重算并继续读取最近写入帧槽的持久化全分辨率辐照度图。
//!
//! | 目录/文件 | 职责 |
//! |---|---|
//! | `config/` | 设置真源与唯一范围表、四档画质画像、门控状态机、级联体积几何 |
//! | `resources/` | 类型化 UBO/表解码、DEVICE_LOCAL 常驻表、双缓冲 SCGI 屏幕目标、管线配方 |
//! | `passes/` | 按帧内顺序拆分的 6 组独立 pass 录制束 + 统一帧调度编排 `scheduler` |
//! | `port/` | 对外控制面（`gi_set` / `gi_stats` / `scgi_stats` / `scgi_low_probe` / `gi_census` / `gi_estimate_probe`） |
//! | `gi_gpu.rs` | `GiStage` / `GiGpu` 自治 GPU 运行时包 |

pub mod config;
#[cfg(test)]
mod contract_tests;
pub mod gi_gpu;
pub mod passes;
pub mod port;
pub mod resources;

pub use self::config::{GiQuality, GiSettings, GI_PARAM_RANGES};
pub use self::gi_gpu::{GiGpu, GiStage, GiUiSnapshot};
pub use self::passes::{
    GiEmissiveIncrement, GiFrameDraw, GiFrameState, GiPrepareContext, GiPreparedFrame,
};
pub use self::port as gi_port;
