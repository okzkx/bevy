//! `render` 的最底层，其余目录都建立在它之上。依赖单向，自上而下：
//!
//! | 子目录 | 内容 |
//! |---|---|
//! | `device` | 设备上下文、交换链、内存契约与 buffer、屏障助手、诊断回读、队列传输与 timeline ticket、槽位账与采样器 |
//! | `asset` | bevy 资产 → 渲染器规格与 staging 字节的纯转换 |
//! | `math` | 纯 CPU 渲染数学助手（八面体方向桶映射等） |
//! | `target` | 附件图像：颜色/深度目标与格式常量 |
//! | `binding` | 绑定契约：set 布局声明、shader ABI 表、管线布局配方与对账 |
//! | `pipeline` | 管线骨架：图形句柄、compute、全屏管线的创建与持有 |
//! | `record` | 命令录制助手：绑定、viewport、dispatch、全屏 pass |
//!
//! 目录间依赖：`device` 不依赖 core 里的其他目录；`asset` 不依赖任何 core 子目录（纯 CPU）；`target` 只依赖 `device`；`binding`
//! 依赖 `device`（建布局、挂调试名）；`record` 依赖 `binding`（绑定序校验）与 `device`
//! （屏障助手）；`pipeline` 依赖 `binding`（按配方建）、`record`（交出录制句柄）和 `device`。
//! `resident` 只用 `device` 与 `binding`。

pub(super) mod asset;
pub(super) mod binding;
pub(super) mod contracts;
pub(super) mod device;
pub(super) mod frame_pool;
pub(super) mod math;
pub(super) mod pipeline;
pub(super) mod port_error;
pub(super) mod record;
pub(super) mod target;
