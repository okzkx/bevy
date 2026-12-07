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
//!   类型化错误与统一错误通道（[`common::error`]）、错误处理语法糖（[`common::error_syntax`]）；
//! - [`render`]：Vulkan 资源与录制——`core`（Vulkan 地基 + 管线标准件，含 device transfer）、
//!   `resident`（常驻 GPU 数据：池/贴图/描述符表/实例表/光源表）、`passes`
//!   （按功能：可见性链、G-buffer、阴影、光照、透明、后处理、UI）、`frame`（帧槽与
//!   整帧录制）、`stats`（计时与监控读数）；各 GPU 特性的开关与诊断账面随所属功能；
//! - [`scene`]：ECS 侧场景机制（零 Vulkan 调用）——机制侧 `mechanism`（材质缝、
//!   稳定槽账本与变更发现、驻留管理、相机/日光控制与输入仲裁窄接口、对象/资产/
//!   Transform 写操作封装、层级树索引）+ 业务侧 `content`（进场/取景/灯光参数/
//!   进场核验）；两侧都私有，外部只用 `scene::X`；
//! - [`overlay`]：egui 调试 UI（裸接 ash）——框架侧 `framework`（Context/字体、
//!   Update 的 egui pass、输入桥、发布 `PointerCapture`、绘制段 `paint_overlay`）+
//!   业务侧 `tool_window`/`widgets`（工具窗口各页、坐标轴指示器、加载弹窗）；
//! - [`remote`]：BRP 远程直控通道（HTTP JSON-RPC @ 127.0.0.1:15702）——
//!   [`remote::AshRemotePlugin`] 是协议面注册单点，方法族按域分子模块；写侧复用
//!   scene 机制层的 Transform 编辑、相机给值与对象/资产操作封装，读侧直读 scene/
//!   render 的账面，与 overlay 同源而不经过 overlay；
//! - [`driver`]：帧编排——[`AshDriverPlugin`](driver::AshDriverPlugin)（禁渲染补位 +
//!   设置资源插入 + 系统进调度；子模块 `vulkan_lifecycle` 初始化链与反序拆除、`render_loop`
//!   帧循环 `draw_frame`、`drawlist` DrawList 组装、`pacing` 帧率同步应用）、`upload`
//!   （上传编排 `flush_uploads`：Last 里排在驻留 tick 之后、draw_frame 之前）；
//! - main.rs：纯组装（装配级配置 + 插件清单，业务逻辑不进 main）。

// 文档按 `cargo doc --document-private-items` 阅读，模块文档链到私有项是有意的
#![allow(rustdoc::private_intra_doc_links)]

pub mod common;
pub mod driver;
pub mod overlay;
pub mod remote;
pub mod render;
pub mod scene;
