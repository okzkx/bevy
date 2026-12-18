//! 炫技与自然环境视觉效果层（「衣服」层）：松耦合、好拔插、好看为主。
//!
//! 标准 6 件套模块范式（新增一件衣物无需修改任何骨架、皮肤、帧编排或驱动源码）：
//! 1. 在本目录下新建独立子目录 `src/render/effects/<effect_name>/`，内含：
//!    - `mod.rs`：模块入口、导出静态 `PIPELINES` / `SET_LAYOUTS` 与 `register_settings(app)`；
//!    - `settings.rs`：纯数据 Bevy `Resource`（零 Vulkan 依赖，供 Egui / BRP 读写）；
//!    - `feature.rs`：实现 [`RenderFeature`]（`tier() == FeatureTier::Clothes`，通过
//!      `extract_settings` 从世界读取自己的设置，无需改写驱动参数束）；
//!    - `passes/`：1～N 个实现 [`RenderPass`] 的通道结构体；
//!    - 配套 WGSL 着色器放入 `shaders/effects/<effect_name>/`。
//! 2. 在本文件下方的 [`register_clothes_settings`]、[`mount_clothes_features`] 与
//!    [`PIPELINES`] / [`SET_LAYOUTS`] 对应位置各加一行装配即可接入全生命周期与热重载；
//!    删除或注释该行即刻彻底卸载，关闭总开关即刻零指令退回纯净骨架+皮肤基线。
//!
//! 双轨约束：本层显式豁免单文件 700 行红线，但强制守住单向不反向污染、零显存泄漏与 0 VUID。

use bevy::prelude::App;

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayoutDesc;

use crate::render::feature_pass::{FeatureCreateCtx, RenderFeatureHost};

/// 全部已启用衣物模块自声明的管线配方切片（编译期自动并入 `render::registry::ALL_PIPELINES`）。
pub(crate) const PIPELINES: &[&PipelineDesc] = &[];

/// 全部已启用衣物模块自声明的描述符集布局切片（编译期自动并入 `render::registry::ALL_SETS`）。
pub(crate) const SET_LAYOUTS: &[&SetLayoutDesc] = &[];

/// 统一注册全部衣物模块的纯数据 `*Settings` 资源（零 Vulkan 调用）。
///
/// 新增带参数的衣物模块只需在此追加一行 `my_effect::register_settings(app);`。
pub fn register_clothes_settings(_app: &mut App) {}

/// 启动期统一挂载全部已启用的衣物模块到 [`RenderFeatureHost`]，返回实际挂载数量。
///
/// 新增衣物模块只需在此追加一行 `host.register(Box::new(MyEffect::create(create)?))`；
/// 注释掉该行即刻彻底拔除，零残留显存与命令。
///
/// # Errors
/// 任一衣物模块初始化或注册失败。
pub fn mount_clothes_features(
    _host: &mut RenderFeatureHost,
    _create: &mut FeatureCreateCtx<'_>,
) -> Result<usize> {
    Ok(0)
}

#[cfg(test)]
mod clothes_template_tests;
