//! Vulkan 资源的创建与拆除：把设备底座、帧执行件、常驻数据表与统一聚合的 [`CoreRenderPacks`]
//! 放在同一文件里对照管理。
//!
//! - `init_vulkan`（Startup）：一次建好全部资源，全成功才插入 World，任一步失败则一个都不插、程序退出。
//! - `teardown_vulkan`（退出时）：先 `device_wait_idle`，再严格按反序拆除（`RenderFeatureHost`
//!   先拆扩展后拆托管特性 → `SetLayouts` → `CoreRenderPacks` 直管核心包 → 帧池/交换链 → 常驻表/池/上传器/计时器 → `Context`）。

use bevy::{
    ecs::system::NonSendMarker,
    prelude::*,
    window::{PrimaryWindow, RawHandleWrapper},
};

use ash_macros::system;

use crate::{
    common::error::Result,
    common::error_syntax::ResultTierExt,
    render::{
        mount_extension_features, BindlessTextureTable, Context, CoreRenderPacks, CoreRenderStages,
        FeatureCreateCtx, FeatureStages, FramePool, FrameUniformTable, GpuTimer, ImageCache,
        InstanceTable, MeshPool, RayTracingSettings, RenderFeatureHost, SetLayouts,
        ShaderReloadState, Swapchain, Uploader, MAX_FRAMES_IN_FLIGHT, TABLE_CAPACITY,
    },
};

use super::shader_reload::{load_startup_shaders, ShaderHotReloader};

/// 取主窗口句柄，建好全部 Vulkan 资源后插入 World；任一步失败直接报错退出。
///
/// 坑：窗口句柄不能改用 `Single` 参数——取不到时整个 system 会被静默跳过，程序既不初始化也不退出。
#[system]
pub(super) fn init_vulkan(
    wrapper: Query<&RawHandleWrapper, With<PrimaryWindow>>,
    _main_thread: NonSendMarker,
    mut reload_state: ResMut<ShaderReloadState>,
    mut commands: Commands,
) -> Result<(), BevyError> {
    let wrapper = wrapper.single().or_fatal(
        "PrimaryWindow 上取不到唯一的 RawHandleWrapper：窗口未在 Startup 前建好，时序假设被打破",
    )?;
    let bundle = try_init_vulkan(wrapper, &mut reload_state)
        .or_fatal("Vulkan 初始化失败，资源束一个都不插入")?;
    let rt_available = bundle.packs.ray_tracing_available();
    let mut names = bundle.base.insert_all(&mut commands);
    // 光线求交自治包只在设备支持时存在；设置已由 register_base_settings 占位，这里按探测结果同步 enabled 初值。
    commands.insert_resource(RayTracingSettings {
        enabled: rt_available,
        view: 0,
        debug: false,
    });
    names.extend(bundle.packs.insert_all(&mut commands));
    let extension_count = bundle.feature_host.extension_count();
    let feature_count = bundle.feature_host.feature_count();
    commands.insert_resource(bundle.feature_host);
    names.push("RenderFeatureHost");
    commands.insert_resource(bundle.shader_reloader);
    names.push("ShaderHotReloader");
    info!(
        "[startup] Vulkan 全链就绪（{MAX_FRAMES_IN_FLIGHT} 帧在飞，常驻表容量 {TABLE_CAPACITY}，托管特性 {feature_count} + 扩展 {extension_count}）：{}；清屏+剔除+遮挡+选档+组装+绘制自下一帧（Last）起",
        names.join(" + "),
    );
    Ok(())
}

/// 初始化链总产物：底层底座/常驻资源（[`BaseVulkanChain`]）+ 统一核心包（[`CoreRenderPacks`]）+ 独立通道托管器（[`RenderFeatureHost`]）+ 着色器热重载器。
struct VulkanBundle {
    base: BaseVulkanChain,
    packs: CoreRenderPacks,
    feature_host: RenderFeatureHost,
    shader_reloader: ShaderHotReloader,
}

/// 创建链按构造依赖分段：外部着色器库 → 设备根 → 帧级执行件 → 常驻数据 → 统一核心功能包装配（阶段 A/B）。
fn try_init_vulkan(
    wrapper: &RawHandleWrapper,
    reload_state: &mut ShaderReloadState,
) -> Result<VulkanBundle> {
    // ---- 外部着色器库（命中本地内容哈希缓存毫秒级就绪，与热重载合一） ----
    let shader_reloader = load_startup_shaders(reload_state)?;

    // ---- 设备根：全局唯一，其余资源都向它借 Device ----
    let ctx = Context::new(wrapper)?;
    let swapchain = Swapchain::new(&ctx)?;

    // ---- 帧级执行件：按在飞帧数各开一份，每帧轮换 ----
    let frame_pool = FramePool::new(&ctx, swapchain.extent)?;
    let mut uploader = Uploader::new(
        &ctx,
        1024 * 1024, // 暂存区 1MB
        2,           // 上传槽数
    )?;
    let frame_uniform_table = FrameUniformTable::new(&ctx.device, ctx.memory_contract())?;
    // 设备不支持时间戳查询时自动停用，不影响渲染
    let gpu_timer = GpuTimer::new(&ctx)?;

    // ---- GPU 常驻资源：先建池/缓存，再建 GPU 表 ----
    let ray_tracing_enabled = ctx.ray_tracing_support().enabled();
    let mesh_pool = MeshPool::new(&ctx, ray_tracing_enabled);
    let image_cache = ImageCache::default();
    // 会提交上传（构造内当场等完）：0 号槽的白色兜底贴图
    let bindless_texture_table = BindlessTextureTable::new(&ctx, &mut uploader, TABLE_CAPACITY)?;
    let instance_table = InstanceTable::new(&ctx, ray_tracing_enabled)?;

    // ---- 统一基础核心功能包 + 特性层独立通道装配（阶段 A/B，互不跨包依赖） ----
    // 声明顺序决定失败栈展开时的逆序 Drop：必须满足 feature_host → packs → set_layouts → base，
    // 且在 Uploader 建好后的任一可失败步骤出错时先 device_wait_idle 排空在飞传输再析构。
    let wait_idle_on_err = |_: &crate::common::error::VulkanError| {
        // # Safety: `ctx.device` 在当前栈帧存活期内有效。
        unsafe {
            let _ = ctx.device.device_wait_idle();
        }
    };
    let shaders = shader_reloader.library();
    let core_stages = CoreRenderStages::new(&ctx, &mut uploader, &frame_pool, swapchain.extent)
        .inspect_err(wait_idle_on_err)?;
    let feature_stages = FeatureStages::new(&ctx, &frame_uniform_table, swapchain.extent)
        .inspect_err(wait_idle_on_err)?;
    let feature_layouts = feature_stages.layouts();
    let set_layouts = core_stages
        .build_set_layouts(
            &ctx,
            &bindless_texture_table,
            &frame_uniform_table,
            &instance_table,
            &feature_layouts,
        )
        .inspect_err(wait_idle_on_err)?;
    let rt_available = core_stages.ray_tracing_available();
    let packs = core_stages
        .finish(&ctx, &set_layouts, shaders)
        .inspect_err(wait_idle_on_err)?;
    let mut feature_host = RenderFeatureHost::default();
    feature_stages
        .mount_all(&ctx, &set_layouts, shaders, rt_available, &mut feature_host)
        .inspect_err(wait_idle_on_err)?;

    // ---- 挂载扩展层独立通道（在特性之后注册，退出时严格先于特性逆序拆除） ----
    let mut create_ctx = FeatureCreateCtx {
        ctx: &ctx,
        set_layouts: &set_layouts,
        shaders,
        uploader: &mut uploader,
        extent: swapchain.extent,
        ray_tracing_available: packs.ray_tracing_available(),
    };
    let _ = mount_extension_features(&mut feature_host, &mut create_ctx)
        .inspect_err(wait_idle_on_err)?;

    Ok(VulkanBundle {
        base: BaseVulkanChain {
            set_layouts,
            ctx,
            swapchain,
            frame_pool,
            uploader,
            frame_uniform_table,
            gpu_timer,
            mesh_pool,
            image_cache,
            bindless_texture_table,
            instance_table,
        },
        packs,
        feature_host,
        shader_reloader,
    })
}

/// 退出时先等 GPU 空闲，再严格按反序拆除全部资源：
/// 独立通道托管器（先扩展后特性）→ 纯借用布局索引 → 直管核心功能包（调试壳 → 基础）→ 帧池/交换链 → 常驻表/池 → `Context`。
///
/// 坑：不能等 Bevy 退出时自动清理——那时资源释放顺序不确定，而且窗口已经先销毁了。
/// 坑：等 GPU 空闲不代表显示端已用完交换链，详见 `Swapchain::rebuild`。
#[system]
pub(super) fn teardown_vulkan(world: &mut World) {
    let had_vulkan = world.get_resource::<Context>().is_some();
    if let Some(ctx) = world.get_resource::<Context>() {
        match unsafe { ctx.device.device_wait_idle() } {
            Ok(()) => info!("[exit] 退出排空：device_wait_idle 完成，队列无在飞工作"),
            Err(e) => warn!("退出排空失败（设备丢失？），继续按反序拆除: {e}"),
        }
    }
    // 1. 严格按「先拆扩展再拆托管特性（RenderFeatureHost）→ 移出布局索引 → 拆调试壳与基础包 → 拆帧池/常驻池/Context」反序拆除
    world.remove_resource::<RenderFeatureHost>();
    world.remove_resource::<SetLayouts>();
    CoreRenderPacks::remove_all(world);
    // 2. 最后拆除帧池、交换链、常驻表/池与设备根（初始化失败时全为空操作）
    BaseVulkanChain::remove_all(world);
    if had_vulkan {
        info!("[exit] 退出拆除完成：排空 → 独立通道托管器（先扩展后特性）→ 核心功能包（调试壳→基础）→ 帧池/交换链 → 常驻表/资产池/上传器/计时器 → Context");
    }
}

/// 底座资源表：表中顺序即拆除顺序（`SetLayouts` 已在核心包前移除，这里兜底再删无害）。
macro_rules! base_chain {
    ($($ty:ty => $field:ident),* $(,)?) => {
        struct BaseVulkanChain {
            $($field: $ty,)*
        }

        impl BaseVulkanChain {
            fn insert_all(self, commands: &mut Commands) -> Vec<&'static str> {
                vec![$({
                    commands.insert_resource(self.$field);
                    stringify!($ty)
                },)*]
            }

            fn remove_all(world: &mut World) {
                $(world.remove_resource::<$ty>();)*
            }
        }
    };
}

base_chain! {
    SetLayouts => set_layouts,
    FramePool => frame_pool,
    Swapchain => swapchain,
    InstanceTable => instance_table,
    Uploader => uploader,
    MeshPool => mesh_pool,
    FrameUniformTable => frame_uniform_table,
    BindlessTextureTable => bindless_texture_table,
    ImageCache => image_cache,
    GpuTimer => gpu_timer,
    Context => ctx,
}
