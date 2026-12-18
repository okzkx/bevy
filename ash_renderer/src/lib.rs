//! 自研 ash Vulkan 渲染器（lib 部分）。
//!
//! 本 crate 是学习项目的渲染器落位：bin 目标（`src/main.rs`）为宿主壳入口，只做统筹
//! （组装插件后交出调度，零 Vulkan 调用）；Vulkan 编排与资源全在本 lib。
//!
//! 分层（上层可依赖下层，反向不允许；整体单向无环）：
//!
//! ```text
//! main（装配：引用各层插件）
//!   driver（帧编排）──► overlay（egui 调试 UI）──┐
//!     │                 remote（BRP 远程通道）───┤
//!     └──────────────────────────────────────────┴─► scene（ECS 侧场景机制）
//!                                                     ──► render（Vulkan 资源与录制）
//!                                                           ──► common（工具层）
//! ```
//!
//! 允许的顶层依赖：driver → overlay/scene/render/common；overlay、remote →
//! scene/render/common（两者互不依赖，也不依赖 driver）；scene → render/common；
//! render → common；common 不依赖任何顶层模块。下层需要被上层"排在之后/之前"
//! 时暴露 `SystemSet`（如 `scene::ResidencySet`、`scene::PointerCaptureSet`），由
//! 上层声明排序；跨层共享的设置/读数类型下沉到被双方依赖的那层（如
//! `render::RenderMode`、`render::FrameSyncSettings`、`scene::DrawListVerify`）。
//!
//! 各层职责：
//! - [`common`]：工具层（横切、零业务依赖）——GPU 记录字节打包（[`common::bytes`]）、
//!   类型化错误与统一错误通道（[`common::error`]）、错误处理语法糖（[`common::error_syntax`]）、
//!   一次性告警门控（[`common::once_log`]）与 PPM 取证写盘（[`common::ppm`]）；
//! - [`render`]：Vulkan 渲染层，内部按「骨架核心 → 皮肤（基础核心渲染）→ 衣服（松耦合炫技效果）+
//!   末段调试工具壳」分层治理——`core`（Vulkan 地基与管线标准件）、`resident`（常驻 GPU 资源池与表）、
//!   `passes`（骨架主干、皮肤核心渲染与末段调试工具包）、`frame`（帧槽与整帧录制）、
//!   `stats`（计时与监控读数）、`registry`（布局与着色器契约表）；
//! - [`scene`]：ECS 侧场景机制（零 Vulkan 调用）——机制侧 `mechanism`（宿主补位、稳定槽账本、
//!   资产事件与流式 glTF、显存驻留、双模式相机/日光/点选交互、对象/资产编辑、压测生成）+ 业务侧
//!   `content`（默认场景进场参数与核验）；对外以 3 个组合插件（`SceneHostEntryPlugin` /
//!   `SceneInteractionPlugin` / `SceneAssetStreamingPlugin`）供 `main.rs` 装配；
//! - [`overlay`]：egui 调试 UI（裸接 ash，零底层 Vulkan 依赖）——框架侧 `framework`（Context/字体、
//!   Update 的 egui pass、输入桥、发布 `PointerCapture`、绘制段 `paint_overlay`）+
//!   业务侧 `tool_window`/`widgets`（工具窗口 16 页、坐标轴/光方向指示器、加载弹窗、光源徽标与快捷条）；
//! - [`remote`]：BRP 远程直控通道（HTTP JSON-RPC @ 127.0.0.1:15702）——
//!   [`remote::AshRemotePlugin`] 是协议面注册单点，方法族按域分子模块；写侧复用
//!   scene 机制层的 Transform 编辑、相机给值与对象/资产操作封装，读侧直读 scene/
//!   render 的账面，与 overlay 同源而不经过 overlay；
//! - [`driver`]：帧编排——[`AshDriverPlugin`](driver::AshDriverPlugin)（禁渲染补位 +
//!   设置资源插入 + 系统进调度；子模块 `vulkan_lifecycle` 初始化链与反序拆除、`render_loop`
//!   帧循环 `draw_frame`、`drawlist` DrawList 组装、`pacing` 帧率同步、`shader_reload` 热重载驱动）、
//!   `upload`（上传编排 `flush_uploads`：Last 里排在驻留 tick 之后、draw_frame 之前）；
//! - main.rs：纯组装（五大块插件装配清单，业务逻辑不进 main）。

// 文档按 `cargo doc --document-private-items` 阅读，模块文档链到私有项是有意的
#![allow(rustdoc::private_intra_doc_links)]

/// 公共工具层门面（本体已迁入 `ash_common`；Vulkan 错误类型已迁入 `ash_render_core::error`）。
pub mod common {
    pub use ash_common::{bytes, error_syntax, material, once_log, ppm, priority_worker_pool};
    pub mod error {
        pub use ash_common::error::{fatal_gate, fatal_pending, tier_handler};
        pub use ash_render_core::error::{Result, VulkanError};
    }
}
pub mod driver;
pub mod overlay;
pub mod remote;
pub mod render;
pub mod scene;

#[cfg(test)]
mod architecture_tests;
