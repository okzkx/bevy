//! 渲染底座包（`ash_render_core`）：提供 Vulkan 设备与同步底座、常驻几何/贴图/实例/光源表、
//! 跨通道共享布局与纯数据契约、统一外部着色器库与热重载依赖图、性能观测统计，以及
//! 皮肤与衣服共用的独立通道标准范式（`feature_pass`）。

pub mod core;
pub mod error;
pub mod feature_pass;
pub mod resident;
pub mod stats;

pub use self::error::{Result, VulkanError};

/// 常驻表自声明的描述符集布局切片（供顶层 `registry` 编译期扁平汇总）。
pub const SET_LAYOUTS: &[&self::core::binding::set_layout::SetLayoutDesc] =
    self::resident::tables::SET_LAYOUTS;
