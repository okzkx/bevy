//! `render` 的最底层，其余目录都建立在它之上。依赖单向，自上而下：
//!
//! | 子目录 | 内容 |
//! |---|---|
//! | `device` | 设备上下文、交换链、内存契约与 buffer、屏障助手、诊断回读、队列传输与 timeline ticket、槽位账与采样器 |
//! | `asset` | bevy 资产 → 渲染器规格与 staging 字节的纯转换 |
//! | `math` | 纯 CPU 渲染数学助手（视锥平面、八面体方向桶映射等） |
//! | `contracts` | 跨层纯数据契约与轻桥接钩子（曝光/LOD/灯徽标/跨层回调） |
//! | `port_error` | 强类型控制面错误与回读辅助 |
//! | `target` | 附件图像：颜色/深度目标与格式常量 |
//! | `binding` | 绑定契约：set 布局声明、shader ABI 表、管线布局配方与对账、描述符集 RAII 组 |
//! | `pipeline` | 管线骨架：图形句柄、compute、全屏管线、生命周期契约与热重载协调器 |
//! | `record` | 命令录制助手：绑定、viewport、dispatch、全屏 pass |
//! | `frame_pool` | 帧槽命令缓冲、信号量、fence 与主深度附件 |
//!
//! 目录间依赖：`device`/`asset`/`math`/`port_error` 彼此独立；`contracts` 仅依赖 `port_error` 与
//! 轻量句柄类型；`target` 只依赖 `device`；`binding` 依赖 `device`；`record` 依赖 `binding` 与
//! `device`；`pipeline` 依赖 `binding`、`record` 与 `device`；`frame_pool` 依赖 `device` 与 `target`。
//! `resident` 建立在 `core` 之上。

pub mod asset;
pub mod binding;
pub mod contracts;
pub mod device;
pub mod frame_pool;
pub mod math;
pub mod pipeline;
pub mod port_error;
pub mod record;
pub mod target;
