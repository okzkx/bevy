//! 骨架核心、皮肤核心渲染与末段调试工具壳 GPU 功能包的统一生命周期契约。
//!
//! 所有核心自治 GPU 包实现 [`RenderPackLifecycle`]，由 `CoreRenderPacks` 按编译期确定顺序
//! 统一驱动窗口缩放重建（`resize_idle`）与着色器热重载（`reload_pipelines_idle`），消除
//! 驱动层多处手工逐一点名的同步负担。

use ash::vk;

use crate::common::error::Result;
use crate::render::core::device::context::Context;

use super::pipeline_reloader::PipelineReloader;

/// 渲染功能包在三层架构中的静态归属（用于架构自检、文档对账与生命周期日志）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderPackTier {
    /// 层 1 · 骨架核心：关闭全部可选画质后仍保证 3D 场景正常出图的基础主干与公共求交底座。
    Skeleton,
    /// 层 2 · 皮肤：决定写实 PBR 光影根基的核心基础渲染（IBL/阴影/GI/SSAO/SSR/后处理润色）。
    Skin,
    /// 层 3 · 衣服：松耦合可拔插的自然氛围、天气与风格化视觉效果。
    Clothes,
    /// 末段 · 开发调试与交互工具壳：不参与 PBR 光照，仅在显示域末段叠画（Gizmo/描边/UI）。
    DebugShell,
}

/// 窗口缩放时传给全部核心功能包的只读共享上下文（调用方须先完成唯一一次 `device_wait_idle`）。
pub struct ResizeContext<'a> {
    pub ctx: &'a Context,
    pub extent: vk::Extent2D,
    pub depth_images: &'a [vk::Image],
    pub depth_views: &'a [vk::ImageView],
}

/// 骨架核心 / 皮肤 / 末段调试壳 GPU 功能包的统一生命周期契约。
pub trait RenderPackLifecycle {
    /// 稳定包名（用于日志与错误上下文，例如 `"ShadowGpu"`）。
    fn pack_name(&self) -> &'static str;

    /// 所属三层架构层级。
    fn tier(&self) -> RenderPackTier;

    /// 窗口缩放重建（调用方已执行唯一一次 `device_wait_idle`）；不依赖窗口尺寸的包保持空实现。
    fn resize_idle(&mut self, _rc: &ResizeContext<'_>) -> Result<()> {
        Ok(())
    }

    /// 着色器热重载重建（调用方已执行唯一一次 `device_wait_idle`）。
    fn reload_pipelines_idle(&mut self, reloader: &mut PipelineReloader<'_>) -> Result<()>;
}
