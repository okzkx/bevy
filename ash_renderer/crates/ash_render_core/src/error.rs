//! Vulkan 类型化错误与统一结果别名。
//!
//! 帧循环的核心分支逻辑就是区分 `ERROR_OUT_OF_DATE_KHR`（必须重建后重试，不算错误）
//! 与真失败——`String` 承载不了这个语义，所以引入 enum。初始化失败带调用上下文走
//! `Init(String)`；固定容量耗尽与访问越界走 `Capacity(String)`；运行期编排契约被
//! 打破（状态矛盾、误用）走 `Contract(String)`。

use ash::vk;

pub use ash_common::error::{fatal_gate, fatal_pending, tier_handler};

#[derive(Debug, thiserror::Error)]
pub enum VulkanError {
    /// swapchain 与 surface 不再兼容（典型：窗口 resize/最小化）——重建后下一帧重试即可
    #[error("swapchain 已过时（ERROR_OUT_OF_DATE_KHR），需重建后重试")]
    SwapchainOutOfDate,
    #[error("Vulkan 调用失败: {0}")]
    Vk(#[from] vk::Result),
    /// 运行期编排契约被打破：内部状态矛盾或接口误用，状态已不可信
    #[error("运行期编排契约被打破: {0}")]
    Contract(String),
    /// 固定容量耗尽或访问范围越界：显式拒绝，不静默截断、不越界读写
    #[error("容量/范围越界: {0}")]
    Capacity(String),
    #[error("{0}")]
    Init(String),
}

/// 渲染层统一 `Result` 别名：缺省错误 = [`VulkanError`]，第二参可显式改写（如
/// `Result<ImageSpec, ImageSpecError>`）。
pub type Result<T, E = VulkanError> = std::result::Result<T, E>;
