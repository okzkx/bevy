//! 宿主壳入口：禁渲染 Bevy 宿主 + ash 帧循环。
//!
//! `main.rs` 只做顶层装配，一眼可见五大块，**不执行任何 Vulkan 调用**：
//! 1. **禁用官方渲染**：关闭 Bevy 渲染族 8 插件及连带的 `UiPlugin` / `PbrPlugin`；
//! 2. **场景机制（3 组）**：宿主补位与进场、相机与日光交互、资产流送与账本（[`ash_renderer::scene`]）；
//! 3. **远程通道**：BRP HTTP JSON-RPC 调试直控（[`ash_renderer::remote`]）；
//! 4. **调试界面**：窗口内 egui 调试 UI（[`ash_renderer::overlay`]）；
//! 5. **渲染驱动**：上传编排与 Vulkan 帧循环（[`ash_renderer::driver`]）。
//!
//! 帧循环跑在 Bevy runner 里：winit `about_to_wait` 驱动 `app.update()`。
//! 失败处理见 [`ash_renderer::common::error`] 与 `driver` 模块文档。

use ash_renderer::{
    common::error::{fatal_gate, tier_handler},
    driver::{AshDriverPlugin, AshUploadPlugin},
    overlay::OverlayPlugin,
    remote::AshRemotePlugin,
    scene::{SceneAssetStreamingPlugin, SceneHostEntryPlugin, SceneInteractionPlugin},
};
use bevy::{
    anti_alias::AntiAliasPlugin,
    core_pipeline::CorePipelinePlugin,
    gizmos_render::GizmoRenderPlugin,
    pbr::PbrPlugin,
    post_process::PostProcessPlugin,
    prelude::*,
    render::{pipelined_rendering::PipelinedRenderingPlugin, RenderPlugin},
    sprite_render::SpriteRenderPlugin,
    ui::UiPlugin,
    ui_render::UiRenderPlugin,
};

/// `main` 返回 `AppExit`：Bevy 已实现 `Termination`（Success=0 / Error=1），
/// 失败优雅退出时调用方能拿到非零退出码。
fn main() -> AppExit {
    App::new()
        // 统一错误通道：system/observer/command 的 Err 全交 tier_handler 按 Severity
        // 分流；致命错误由 fatal_gate 写 AppExit 退出，挂 First 让它尽早执行。
        .set_error_handler(tier_handler)
        .add_systems(First, fatal_gate)
        // —— 1. 基础宿主与禁用官方渲染 ——
        .add_plugins(
            DefaultPlugins
                .build()
                // 资产根指到仓库根 assets/（默认 Sponza 与场景资产在此）：默认按
                // CARGO_MANIFEST_DIR（cargo run → ash_renderer/）或 exe 目录（直跑 →
                // target/debug/）解析，两种跑法都到不了仓库根，故编译期拼出确定位置。
                .set(AssetPlugin {
                    file_path: format!("{}/../assets", env!("CARGO_MANIFEST_DIR")),
                    ..default()
                })
                .disable::<RenderPlugin>()
                .disable::<PipelinedRenderingPlugin>()
                .disable::<CorePipelinePlugin>()
                .disable::<PostProcessPlugin>()
                .disable::<AntiAliasPlugin>()
                .disable::<SpriteRenderPlugin>()
                .disable::<UiRenderPlugin>()
                .disable::<GizmoRenderPlugin>()
                // bevy_ui 无消费者（交互全走 egui 与 BRP），禁掉省每帧 ui_focus/ui_layout。
                // 坑：GizmoPlugin 不能禁——per-config 内部插件仍注册 update_gizmo_meshes，
                // 禁主插件后 LightGizmoConfigGroup 资源缺席报错；DefaultPickingPlugins
                // 是 PluginGroup，这里无法整族摘除。
                .disable::<UiPlugin>()
                // 坑：PbrPlugin::build 无条件 load_shader_library!，需要 RenderPlugin 注册的
                // Assets<Shader>，禁 RenderPlugin 后必须连带禁它。StandardMaterial 容器与
                // glTF 材质接入由 SceneHostEntryPlugin 内的材质钩子手动接线。
                .disable::<PbrPlugin>(),
        )
        // —— 2. 场景机制（ECS 侧，零 Vulkan 调用）——
        // 宿主补位（材质缝/宽高比/相机卫兵/可见性豁免）、默认场景进场（含流式 glTF）与压测负载
        .add_plugins(SceneHostEntryPlugin)
        // 双模式相机、虚拟鼠标、左键点选聚焦与日光拖拽控制
        .add_plugins(SceneInteractionPlugin)
        // 稳定槽实例账本、资产变更事件、异步就绪追踪与显存驻留预算规划
        .add_plugins(SceneAssetStreamingPlugin)
        // —— 3. 远程通道（BRP HTTP JSON-RPC @ 127.0.0.1:15702）——
        .add_plugins(AshRemotePlugin)
        // —— 4. 调试界面（egui 裸接 ash，零底层 Vulkan 依赖）——
        .add_plugins(OverlayPlugin)
        // —— 5. 渲染驱动（上传编排 → Vulkan 生命周期与帧循环）——
        .add_plugins((AshUploadPlugin, AshDriverPlugin))
        .run()
}
