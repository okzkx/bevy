//! 自研 ash Vulkan 渲染器顶层装配包（`driver` + `registry` + `main.rs` 宿主壳）。
//!
//! 本仓库采用 9 包分层工作区架构（由 Cargo 编译期硬隔离）：
//!
//! ```text
//!                         ash_common（工具层，零 Vulkan）
//!                                    ▲
//!            ash_render_core（底座 / 常驻池表 / 着色器库 / 统计 / 独立通道范式）
//!               ▲                    ▲                    ▲                ▲
//!               │                    │                    │                │
//!   ash_render_base       ash_render_features   ash_render_extensions   ash_scene（零 Vulkan）
//!   (基础/帧录制/调试壳)   (5 核心特性+天空)     (自然与视觉扩展层)       (ECS 场景机制与内容)
//!               ▲                    ▲                                    ▲
//!               └──────────┬─────────┴────────────────────┬───────────────┘
//!                          │                              │
//!                  ash_overlay（egui 界面，零 Vulkan）  ash_remote（106 BRP，零 Vulkan）
//!                          ▲                              ▲
//!                          └──────────────┬───────────────┘
//!                                         │
//!                       ash_renderer（driver + registry + main）
//! ```

#![allow(rustdoc::private_intra_doc_links)]

/// 公共工具层门面（本体位于 `ash_common`，Vulkan 错误类型位于 `ash_render_core::error`）。
pub mod common {
    pub use ash_common::{bytes, error_syntax, material, once_log, ppm, priority_worker_pool};
    pub mod error {
        pub use ash_common::error::{fatal_gate, fatal_pending, tier_handler};
        pub use ash_render_core::error::{Result, VulkanError};
    }
}

pub use ash_overlay as overlay;
pub use ash_remote as remote;
pub use ash_scene as scene;

pub mod driver;
pub mod render;

#[cfg(test)]
mod architecture_tests;
