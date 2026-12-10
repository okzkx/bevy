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

use crate::common::error_syntax::OnceLog;
use crate::render::{
    AutoWbState, BloomSettings, ColorGradingSettings, ColorScopeReader, ColorScopeSettings,
    ColorScopeTargets, Context, CullDiagnostics, CullSettings, ExposureSettings, FrameSyncSettings,
    FrameTrace, IblSettings, IndirectStats, LodDiagnostics, LodSettings, OcclusionDiagnostics,
    OcclusionSettings, PerfLedger, RenderMode, ShadowSettings, SkySettings, SmaaSettings,
    TodGradeState,
};
use crate::scene::DrawListVerify;
use ash_macros::system;

pub(in crate::driver) mod assets;
mod diagnostics;
/// 上传编排要复用"锚档资产"判定（BLAS 归属与 BLAS 地址表同源）：driver 内可见。
pub(in crate::driver) mod drawlist;
mod pacing;
mod render_loop;
mod resize;
mod ring;
mod streaming;
pub mod upload;
mod view;
mod vulkan_lifecycle;

use pacing::{apply_frame_sync, fallback_wait};
/// 帧循环系统经本层重导出：upload 的排序引用走 `crate::driver::draw_frame`
///（"先上传后画"的编排契约以本层为锚点）。
pub(crate) use render_loop::draw_frame;
use view::{update_auto_wb, update_tod_grade};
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
            .register_asset_loader(ImageLoader::new(CompressedImageFormats::NONE))
            // 各 GPU 特性的开关与诊断账面 + 帧样本账：纯 ECS 侧状态，overlay
            // 缺席时 BRP 仍可用
            .init_resource::<CullSettings>()
            .init_resource::<CullDiagnostics>()
            .init_resource::<IndirectStats>()
            .init_resource::<OcclusionSettings>()
            .init_resource::<OcclusionDiagnostics>()
            .init_resource::<LodSettings>()
            .init_resource::<LodDiagnostics>()
            .init_resource::<ShadowSettings>()
            // Bloom 开关与参数：BRP bloom_set 直达
            .init_resource::<BloomSettings>()
            // 自动曝光（独立显示段模块）：BRP exposure_set 直达
            .init_resource::<ExposureSettings>()
            // 颜色校验：默认关，egui「颜色」页与 BRP color_scope_set 写同一份
            .init_resource::<ColorScopeSettings>()
            .init_resource::<ColorScopeReader>()
            // 显示域校色（11.9）：总开关默认关 + TOD 关键帧（嵌在设置里）+ 自动白平衡
            .init_resource::<ColorGradingSettings>()
            .init_resource::<AutoWbState>()
            .init_resource::<TodGradeState>()
            // SMAA 开关：BRP smaa_set 直达
            .init_resource::<SmaaSettings>()
            // 程序化天空参数：天空面板与 BRP sky_set 写同一份
            .init_resource::<SkySettings>()
            // 环境光照设置（默认关）：BRP ibl_set 写
            .init_resource::<IblSettings>()
            .init_resource::<PerfLedger>()
            // 管线逐段追踪：draw_frame 每帧覆盖写，overlay 管线总览只读；不参与控制
            .init_resource::<FrameTrace>()
            // DrawList 组装对照账面（BRP 开关对照模式）
            .init_resource::<DrawListVerify>()
            // 着色模式：初值 = env ASH_RENDER_MODE；overlay 缺席时帧循环与 BRP 照常读写
            .insert_resource(RenderMode::from_env())
            // 帧率同步设置：开关默认 true（首次运行自动同步）+ 刷新率读数
            .init_resource::<FrameSyncSettings>()
            // update 节流：MAILBOX 没有 vsync 背压，默认 Continuous 会空转烧 CPU；
            // Reactive(1/60) 让空闲时 update 按主屏刷新率封顶，事件（拖拽/输入）仍即时驱动。
            // 之后由 apply_frame_sync 每帧维护，这里只是显示器信息就绪前的初值。
            .insert_resource(WinitSettings {
                focused_mode: UpdateMode::reactive(fallback_wait()),
                unfocused_mode: UpdateMode::reactive_low_power(fallback_wait()),
            })
            .add_systems(Startup, (announce, init_vulkan))
            .add_systems(Update, (apply_frame_sync, update_tod_grade, update_auto_wb))
            // 守卫：初始化失败时资源不插入（全有或全无），缺 Context 直接跳过，
            // 等 AppExit 走退出链——否则 Res<Context> 缺席会让帧循环每帧报错
            .add_systems(
                Last,
                (
                    draw_frame.run_if(resource_exists::<Context>),
                    // 自动白平衡的测光输入：bins 要回读到 CPU 才有 CbCr 均值。
                    // 节流由 ColorScopeReader 自己掌握（默认 125 ms），这里只管到点喂一次。
                    refresh_auto_wb_snapshot
                        .after(draw_frame)
                        .run_if(resource_exists::<Context>),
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

/// 自动白平衡测光回读：颜色校验开着且自动白平衡要用时，按 reader 的节流间隔
/// 把最近一帧 bins 拷回 CPU；[`crate::driver::view::update_auto_wb`] 下一帧消费快照。
#[system]
fn refresh_auto_wb_snapshot(
    mut reader: ResMut<ColorScopeReader>,
    settings: Res<ColorGradingSettings>,
    scope: Res<ColorScopeSettings>,
    targets: Res<ColorScopeTargets>,
    ctx: Res<Context>,
    mut warned_readback: Local<OnceLog>,
) {
    if !(settings.enabled && settings.auto_wb.enabled && scope.enabled) {
        return;
    }
    match reader.refresh(&ctx, &targets, targets.last_slot(), false) {
        Ok(_) => {}
        Err(err) => warned_readback.log(|| warn!("自动白平衡测光回读失败：{err}")),
    }
}

#[system]
fn announce() {
    info!("[startup] 宿主壳启动：渲染族 8 插件已禁用，无 RenderApp / 无 wgpu 初始化");
}
