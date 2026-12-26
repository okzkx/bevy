//! 自然氛围与视觉扩展层（`ash_render_extensions`）：松耦合、好拔插、好看为主。
//!
//! 标准 6 件套模块范式（新增一件扩展无需修改任何基础、特性、帧编排或驱动源码）：
//! 1. 在本包目录下新建独立子目录 `crates/ash_render_extensions/src/<ext_name>/`，内含：
//!    - `mod.rs`：模块入口、导出静态 `PIPELINES` / `SET_LAYOUTS` / `LAYOUT_GATES` 与 `register_settings(app)`；
//!    - `settings.rs`：纯数据 Bevy `Resource`（零 Vulkan 依赖，供 BRP 与外置编辑器读写）；
//!    - `feature.rs`：实现 [`RenderFeature`]（`tier() == FeatureTier::Extension`，通过
//!      `extract_settings` 从世界读取自己的设置，无需改写驱动参数束）；
//!    - `passes/`：1～N 个实现 [`RenderPass`] 的通道结构体；
//!    - 配套 WGSL 着色器放入 `shaders/extensions/<ext_name>/`。
//! 2. 在本文件下方的 [`register_extension_settings`]、[`mount_extension_features`] 与
//!    [`PIPELINES`] / [`SET_LAYOUTS`] / [`LAYOUT_GATES`] 对应位置各加一行装配即可接入全生命周期与热重载；
//!    删除或注释该行即刻彻底卸载，关闭总开关即刻零指令退回纯净基础+特性基线。
//!
//! 双轨约束：本层显式豁免单文件 700 行红线，但强制守住单向不反向污染、零显存泄漏与 0 VUID。

use bevy::prelude::App;

use ash_render_core::core::binding::pipeline_layout::PipelineDesc;
use ash_render_core::core::binding::set_layout::SetLayoutDesc;
use ash_render_core::error::Result;
use ash_render_core::HostLayoutGate;

use ash_render_core::feature_pass::{FeatureCreateCtx, RenderFeatureHost};

/// 全部已启用扩展模块自声明的管线配方切片（编译期自动并入 `render::registry::ALL_PIPELINES`）。
pub const PIPELINES: &[&PipelineDesc] = &[];

/// 全部已启用扩展模块自声明的描述符集布局切片（编译期自动并入 `render::registry::ALL_SETS`）。
pub const SET_LAYOUTS: &[&SetLayoutDesc] = &[];

/// 全部已启用扩展模块自声明的跨端布局守卫切片（编译期自动并入 `render::registry::ALL_LAYOUT_GATES`）。
pub const LAYOUT_GATES: &[HostLayoutGate] = &[];

/// 统一注册全部扩展模块的纯数据 `*Settings` 资源（零 Vulkan 调用）。
///
/// 新增带参数的扩展模块只需在此追加一行 `my_extension::register_settings(app);`。
pub fn register_extension_settings(_app: &mut App) {}

/// 启动期统一挂载全部已启用的扩展模块到 [`RenderFeatureHost`]，返回实际挂载数量。
///
/// 新增扩展模块只需在此追加一行 `host.register(Box::new(MyExtension::create(create)?))`；
/// 注释掉该行即刻彻底拔除，零残留显存与命令。
///
/// # Errors
/// 任一扩展模块初始化或注册失败。
pub fn mount_extension_features(
    _host: &mut RenderFeatureHost,
    _create: &mut FeatureCreateCtx<'_>,
) -> Result<usize> {
    Ok(0)
}

#[cfg(test)]
mod extension_template_tests;
