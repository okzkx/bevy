//! 渲染驱动层：bevy 调度侧的编排插件，横跨 [`crate::scene`]（读账本与变更发现）与
//! [`crate::render`]（驱动资源）——ECS 世界 ↔ GPU 资源的翻译层；帧内调
//! [`crate::overlay`] 的绘制段（`paint_overlay`）。下层与 overlay/remote 均不引用本层，
//! 排序需求经下层暴露的 SystemSet（如 `ResidencySet`）由本层声明。
//!
//! 命名澄清：这里的"驱动"指驱动帧循环与上传链的编排代码，**不是 GPU 驱动**。
//!
//! main 只做统筹（插件组装，见 `src/main.rs`），Vulkan 侧的全部编排住本层：
//!
//! | 时机 | 系统 | 系统本体 | 职责 |
//! |---|---|---|---|
//! | `Startup` | `init_vulkan` | [`vulkan_lifecycle`] | 串链创建全部 Vulkan 资源（**全有或全无**）；失败冒泡统一通道 → 优雅退出 |
//! | `Last` | `flush_uploads`（[`upload`] 注册，先于本表下一行） | [`upload`] | 上传链：账本脏行盘点 → 合批 transfer 提交，先于帧循环 |
//! | `Last` | `draw_frame.run_if(resource_exists::<Context>)` | [`render_loop`] | 帧循环：处理 resize → 等 fence → acquire → 组装 DrawList → 录制提交 → present |
//! | `Last` | `teardown_vulkan.in_set(OnAppExitSystems)` | [`vulkan_lifecycle`] | AppExit 写入后、窗口销毁前反序拆除 |
//!
//! 本层不持有 Vulkan 状态，只做接线（禁渲染补位见 build 内注释）与系统注册；创建链
//! 细节在 [`crate::render`]，子模块只消费重出口类型。子模块按职责分：`vulkan_lifecycle`
//! 初始化与拆除、`render_loop` 帧循环编排、`drawlist` DrawList 组装、`pacing` 帧率同步、
//! `resize`/`streaming`/`ring` 帧级辅助、`view`/`diagnostics` 视图与诊断、`upload` 上传编排、
//! `assets` 上传链的资产业务（BCn 烘焙与磁盘缓存）。
//!
//! 失败处理（**非必要不 panic**）：[`vulkan_lifecycle`]/[`render_loop`] 的系统签名 `Result<(), BevyError>`，
//! `?` 冒泡给 `tier_handler` 按 Severity 分流——不影响运行的（如 OUT_OF_DATE/SUBOPTIMAL
//! 重建后重试）warn 后继续；影响运行的优雅退出（资源反序拆除、窗口自关、退出码 1）。
//! acquire 之后的失败为何必须退出见 [`render_loop`] 模块文档。

use bevy::{
    app::OnAppExitSystems,
    image::{CompressedImageFormatSupport, CompressedImageFormats, ImageLoader},
    prelude::*,
    winit::{UpdateMode, WinitSettings},
};

use crate::render::{
    ray_tracing_port, register_base_settings, register_extension_settings,
    register_feature_settings, Context, GpuRayPickHook, LayoutContractRegistry, LightingGpu,
    LocalLightLookupHook, MonitorHistory, RenderFeatureHost, ALL_PIPELINES, ALL_SETS,
};
use crate::scene::{execute_scene_pick, DrawListVerify, PendingScenePick};
use ash_macros::system;

pub(in crate::driver) mod assets;
mod diagnostics;
/// 上传编排要复用"锚档资产"判定（BLAS 归属与 BLAS 地址表同源）：driver 内可见。
pub(in crate::driver) mod drawlist;
mod pacing;
mod render_loop;
mod resize;
mod ring;
mod shader_reload;
mod streaming;
pub mod upload;
mod view;
mod vulkan_lifecycle;

use pacing::{apply_frame_sync, fallback_wait};
/// 帧循环系统经本层重导出：upload 的排序引用走 `crate::driver::draw_frame`
///（"先上传后画"的编排契约以本层为锚点）。
pub(crate) use render_loop::draw_frame;
use shader_reload::reload_shaders;
use view::{refresh_color_scope_snapshot, update_auto_wb, update_tod_grade};
use vulkan_lifecycle::{init_vulkan, teardown_vulkan};

pub use upload::AshUploadPlugin;

/// 驱动层插件：禁渲染补位（`CompressedImageFormatSupport` 自报）+ Vulkan 三系统进调度。
///
/// 禁渲染名单本身是统筹决策，留在 main；凡"禁了渲染之后必须有人补位"的运行期
/// 职责都归本插件。
pub struct AshDriverPlugin;

impl Plugin for AshDriverPlugin {
    fn build(&self, app: &mut App) {
        // 禁渲染补位：压缩纹理支持自报 + ImageLoader 注册。两者原本由渲染插件的
        // finish() 完成——禁渲染后无人做，贴图 load 会永远卡在 Loading。
        // NONE 只表示不解压缩纹理格式（basis/ktx2），png/jpeg 照常；贴图解码不依赖 GPU。
        app.insert_resource(CompressedImageFormatSupport(CompressedImageFormats::NONE))
            .register_asset_loader(ImageLoader::new(CompressedImageFormats::NONE));
        // 全部渲染功能的纯数据设置与只读诊断账面按三层独立归口注册（overlay 缺席时 BRP 仍可用）
        register_base_settings(app);
        register_feature_settings(app);
        register_extension_settings(app);
        // 跨层轻量桥接钩子与契约表：让 scene / remote 仅依赖底座，彻底解耦具体基础/扩展包
        app.insert_resource(GpuRayPickHook(ray_tracing_port::gpu_ray_pick))
            .insert_resource(LocalLightLookupHook(|world, slot| {
                let record = world
                    .get_resource::<LightingGpu>()?
                    .clusters()
                    .light_record(slot)?;
                Some((
                    Vec3::new(
                        record.pos_radius[0],
                        record.pos_radius[1],
                        record.pos_radius[2],
                    ),
                    record.pos_radius[3],
                ))
            }))
            .insert_resource(LayoutContractRegistry {
                pipelines: ALL_PIPELINES,
                sets: ALL_SETS,
            });
        app
            // DrawList 组装对照账面（BRP 开关对照模式）
            .init_resource::<DrawListVerify>()
            // 独立 0.5s 监控采样底座（脱离任何视口 UI，确保 BRP monitor_stats / monitor_history 始终跳数）
            .init_resource::<MonitorHistory>()
            // update 节流：MAILBOX 没有 vsync 背压，默认 Continuous 会空转烧 CPU；
            // Reactive(1/60) 让空闲时 update 按主屏刷新率封顶，事件（拖拽/输入）仍即时驱动。
            // 之后由 apply_frame_sync 每帧维护，这里只是显示器信息就绪前的初值。
            .insert_resource(WinitSettings {
                focused_mode: UpdateMode::reactive(fallback_wait()),
                unfocused_mode: UpdateMode::reactive_low_power(fallback_wait()),
            })
            .add_systems(Startup, (announce, init_vulkan))
            .add_systems(
                Update,
                (
                    tick_monitor_history,
                    apply_frame_sync,
                    update_tod_grade,
                    update_auto_wb,
                ),
            )
            // 守卫：初始化失败时资源不插入（全有或全无），缺 Context 直接跳过，
            // 等 AppExit 走退出链——否则 Res<Context> 缺席会让帧循环每帧报错
            .add_systems(
                Last,
                (
                    reload_shaders.run_if(resource_exists::<Context>),
                    extract_feature_settings.run_if(resource_exists::<RenderFeatureHost>),
                    draw_frame.run_if(resource_exists::<Context>),
                    flush_feature_world_updates.run_if(resource_exists::<RenderFeatureHost>),
                    // 颜色校验与自动白平衡测光回读：节流由 ColorScopeReader 自己掌握（默认 125 ms）。
                    refresh_color_scope_snapshot
                        .after(draw_frame)
                        .run_if(resource_exists::<Context>),
                    // 3D 视口左键点选执行：仅在鼠标抬起且位移未超阈值时运行，平时零开销。
                    process_pending_scene_pick.after(draw_frame),
                )
                    .chain()
                    .before(OnAppExitSystems),
            )
            // 退出拆除：OnAppExitSystems 在 AppExit 写入之后、despawn_windows 销毁窗口
            // 之前跑——Vulkan 对象（surface）必须死在 hwnd 之前。
            .add_systems(
                Last,
                teardown_vulkan
                    .in_set(OnAppExitSystems)
                    .run_if(|messages: Res<Messages<AppExit>>| !messages.is_empty()),
            );
    }
}

#[system]
fn tick_monitor_history(
    time: Res<Time>,
    mut history: ResMut<MonitorHistory>,
    ctx: Option<Res<Context>>,
) {
    history.tick_and_sample(time.delta_secs(), ctx.as_deref());
}

#[system]
fn announce() {
    info!("[startup] 宿主壳启动：渲染族 8 插件已禁用，无 RenderApp / 无 wgpu 初始化");
}

#[system]
fn extract_feature_settings(world: &mut World) {
    if crate::common::error::fatal_pending() {
        return;
    }
    world.resource_scope(|world, mut host: Mut<RenderFeatureHost>| {
        host.extract_all_settings(world);
    });
}

#[system]
fn flush_feature_world_updates(world: &mut World) {
    if crate::common::error::fatal_pending() {
        return;
    }
    world.resource_scope(|world, mut host: Mut<RenderFeatureHost>| {
        host.flush_all_world_updates(world);
    });
}

#[system]
fn process_pending_scene_pick(world: &mut World) {
    let Some(req) = world
        .get_resource_mut::<PendingScenePick>()
        .and_then(|mut pending| pending.take())
    else {
        return;
    };
    if let Err(err) = execute_scene_pick(world, req, true) {
        warn!("场景点选执行失败：{err}");
    }
}
