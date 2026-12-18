//! 工具层（横切）：错误类型、错误处理语法糖与 GPU 记录字节打包，零业务依赖，全库可用。
//!
//! | 子模块 | 职责 |
//! |---|---|
//! | [`bytes`] | 定长 GPU 记录的字节打包与小端读取（含 IEEE fp16 解码） |
//! | [`error`] | 类型化错误（`VulkanError`：OUT_OF_DATE 是控制流，不是失败）+ 统一错误通道（`tier_handler` 按 Severity 分流，`fatal_gate` 写 AppExit 退出） |
//! | [`error_syntax`] | 错误处理语法糖（`or_warn`/`or_fatal`/`ok_or_fatal`/`fatal` 一行冒泡、`unwrap_or_return!` 判空早退） |
//! | [`material`] | 纯数据 PBR 材质资产 [`material::AshMaterial`] 与实体挂件 [`material::AshMeshMaterial`]（零 `bevy_pbr` / `wgpu` 依赖） |
//! | [`once_log`] | 一次性日志门控 [`once_log::OnceLog`]（替代散落 `Local<bool>` 告警去重样板） |
//! | [`ppm`] | 零 `expect` 的 RGB8/RGBA8 → PPM (P6) 编码与写盘助手 |
//! | [`priority_worker_pool`] | 通用最小堆优先级后台工作线程池（支持每线程独立状态与优雅退出） |
//!
//! 依赖方向：本层是最底层，不依赖任何其他顶层模块；其余各层都可以向下依赖
//! 本层（分层总览见 lib.rs）。

pub mod bytes;
pub mod error;
pub mod error_syntax;
pub mod material;
pub mod once_log;
pub mod ppm;
pub mod priority_worker_pool;
