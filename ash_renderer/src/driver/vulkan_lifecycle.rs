//! Vulkan 资源的创建与拆除。创建顺序和拆除顺序放在同一个文件里对照着看。
//!
//! - `init_vulkan`（Startup）：一次建好全部资源，全成功才插入 World，任一步失败就一个都不插、程序退出。
//! - `teardown_vulkan`（退出时）：在窗口销毁前，按 `init_chain!` 表里的顺序逐个拆除。

use bevy::{
    ecs::system::NonSendMarker,
    prelude::*,
    window::{PrimaryWindow, RawHandleWrapper},
};

use ash::vk;
use ash_macros::system;

use crate::{
    common::error::Result,
    common::error_syntax::ResultTierExt,
    render::{
        BindlessTextureTable, Context, DebugDrawGpu, DebugDrawStage, FramePool, FrameUniformTable,
        GBufferGpu, GBufferStage, GiGpu, GiStage, GpuTimer, IblGpu, IblStage, ImageCache,
        InstanceTable, LightingGpu, LightingStage, MeshPool, OverlayGpu, PostGpu, PostStage,
        RayTracingGpu, RayTracingSettings, RayTracingStage, ReflectionGpu, ReflectionStage,
        SetLayouts, ShadowGpu, ShadowStage, SsaoGpu, SsaoStage, Swapchain, TransparentGpu,
        TransparentStage, Uploader, VisibilityGpu, VisibilityStage, MAX_FRAMES_IN_FLIGHT,
        TABLE_CAPACITY,
    },
};

/// 取主窗口句柄，建好全部 Vulkan 资源后插入 World；任一步失败直接报错退出。
///
/// 坑：窗口句柄不能改用 `Single` 参数——取不到时整个 system 会被静默跳过，程序既不初始化也不退出。
#[system]
pub(super) fn init_vulkan(
    wrapper: Query<&RawHandleWrapper, With<PrimaryWindow>>,
    _main_thread: NonSendMarker,
    mut commands: Commands,
) -> Result<(), BevyError> {
    let wrapper = wrapper.single().or_fatal(
        "PrimaryWindow 上取不到唯一的 RawHandleWrapper：窗口未在 Startup 前建好，时序假设被打破",
    )?;
    let bundle = try_init_vulkan(wrapper).or_fatal("Vulkan 初始化失败，资源束一个都不插入")?;
    let VulkanBundle { chain, ray_tracing } = bundle;
    let mut names = chain.insert_all(&mut commands);
    // 光线求交自治包只在设备支持时存在（RayScene::new 返回 None）：不支持时不插入 RayTracingGpu，
    // draw_frame 的 RayTracingInput 缺席、整段跳过；设置已由 register_feature_settings
    // 占位，这里按探测结果同步 enabled 初值。
    let rt_available = ray_tracing.is_some();
    commands.insert_resource(RayTracingSettings {
        enabled: rt_available,
        view: 0,
        debug: false,
    });
    if let Some(rt_gpu) = ray_tracing {
        commands.insert_resource(rt_gpu);
        names.push("RayTracingGpu");
    }
    info!(
        "[startup] Vulkan 全链就绪（{MAX_FRAMES_IN_FLIGHT} 帧在飞，常驻表容量 {TABLE_CAPACITY}）：{}；清屏+剔除+遮挡+选档+组装+绘制自下一帧（Last）起",
        names.join(" + "),
    );
    Ok(())
}

/// 初始化链的产物：必选项进 [`InitChain`]（按表拆除），光线求交自治包可选。
struct VulkanBundle {
    chain: InitChain,
    ray_tracing: Option<RayTracingGpu>,
}

/// 创建链按构造依赖分段：设备根 → 帧级执行件 → 常驻数据 → 渲染目标 → 管线。
/// 这不是资源职责分类：FrameUniformTable 在帧级阶段创建，但属于 GPU 表；被借用者必须先于管线创建。
fn try_init_vulkan(wrapper: &RawHandleWrapper) -> Result<VulkanBundle> {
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

    // ---- GPU 常驻资源：先建池/缓存，再建 GPU 表；FrameUniformTable 已在帧级阶段创建 ----
    let ray_tracing_enabled = ctx.ray_tracing_support().enabled();
    let mesh_pool = MeshPool::new(&ctx, ray_tracing_enabled);
    let image_cache = ImageCache::default();
    // 会提交上传（构造内当场等完）：0 号槽的白色兜底贴图
    let bindless_texture_table = BindlessTextureTable::new(&ctx, &mut uploader, TABLE_CAPACITY)?;
    let instance_table = InstanceTable::new(&ctx, ray_tracing_enabled)?;
    // 表面缓存：阶段 A 建布局、默认规格常驻表与初始尺寸的 SCGI 1/4 目标
    let gi_stage = GiStage::new(&ctx, swapchain.extent)?;
    // 光线求交资源族：不支持时 None（整段跳过）
    let ray_tracing_stage = RayTracingStage::try_new(&ctx, swapchain.extent)?;

    // ---- 渲染目标：各渲染效果阶段 A 建目标并交出描述符集布局 ----
    let depth_views: Vec<vk::ImageView> = (0..MAX_FRAMES_IN_FLIGHT)
        .map(|s| frame_pool.depth_view(s))
        .collect();
    let gbuffer_stage = GBufferStage::new(&ctx, swapchain.extent, &depth_views)?;
    let lighting_stage = LightingStage::new(&ctx, swapchain.extent)?;
    let transparent_stage = TransparentStage::new(&ctx)?;
    let shadow_stage = ShadowStage::new(&ctx, swapchain.extent)?;
    // 后处理链阶段 A（含 SMAA 查找表上传，构造内当场等完）
    let post_stage = PostStage::new(&ctx, &mut uploader, swapchain.extent)?;
    let depth_images: Vec<vk::Image> = (0..MAX_FRAMES_IN_FLIGHT)
        .map(|s| frame_pool.depth_image(s))
        .collect();
    let visibility_stage = VisibilityStage::new(&ctx, swapchain.extent, &depth_images)?;
    // 环境光照阶段 A（进程级，不随 swapchain 重建）：捕获 set 直接绑帧 UBO，须在帧 UBO 表之后建
    let ibl_stage = IblStage::new(&ctx, &frame_uniform_table)?;

    // ---- 管线：各布局登记进 SetLayouts 后由各功能阶段 B 装配自治 GPU 包 ----
    let ssao_stage = SsaoStage::new(&ctx, swapchain.extent)?;
    let reflection_stage = ReflectionStage::new(&ctx, swapchain.extent)?;
    let debug_draw_stage = DebugDrawStage::new(&ctx)?;
    let set_layouts = {
        let mut list = vec![
            bindless_texture_table.set_layout(),
            frame_uniform_table.set_layout(),
            instance_table.set_layout(),
            gbuffer_stage.sampled_layout(),
            lighting_stage.set_layout(),
            transparent_stage.set_layout(),
            visibility_stage.occlusion_layout(),
            ibl_stage.set_layout(),
        ];
        list.extend_from_slice(&shadow_stage.layouts());
        list.extend_from_slice(&post_stage.layouts());
        list.extend_from_slice(&gi_stage.layouts());
        list.extend_from_slice(&ssao_stage.layouts());
        list.extend_from_slice(&reflection_stage.layouts());
        list.extend_from_slice(&debug_draw_stage.layouts());
        // 光线求交三套布局（场景常驻集 + 调试懒分配集 + 单射线拾取集）只在设备支持时登记
        if let Some(stage) = &ray_tracing_stage {
            list.extend_from_slice(&stage.layouts());
        }
        SetLayouts::new(list)?
    };
    set_layouts.name_all(&ctx);
    // 阶段 B：各功能接入 SetLayouts 完成自治 GPU 包
    let ibl_gpu = ibl_stage.finish(&ctx)?;
    let gbuffer_gpu = gbuffer_stage.finish(&ctx, &set_layouts)?;
    let shadow_gpu = shadow_stage.finish(&ctx, &set_layouts, ray_tracing_stage.is_some())?;
    let transparent_gpu = transparent_stage.finish(&ctx, &set_layouts)?;
    let overlay_gpu = OverlayGpu::new(&ctx, &set_layouts)?;
    let debug_draw_gpu = debug_draw_stage.finish(&ctx, &set_layouts)?;
    let lighting_gpu = lighting_stage.finish(&ctx, &set_layouts)?;
    let ssao_gpu = ssao_stage.finish(&ctx, &set_layouts)?;
    let reflection_gpu = reflection_stage.finish(&ctx, &set_layouts)?;
    let post_gpu = post_stage.finish(&ctx, &set_layouts)?;
    let visibility_gpu = visibility_stage.finish(&ctx, &set_layouts)?;
    let gi_gpu = gi_stage.finish(&ctx, &set_layouts, ray_tracing_stage.is_some())?;
    let ray_tracing = ray_tracing_stage
        .map(|stage| stage.finish(&ctx, &set_layouts))
        .transpose()?;

    Ok(VulkanBundle {
        chain: InitChain {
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
            visibility_gpu,
            ibl_gpu,
            gbuffer_gpu,
            shadow_gpu,
            transparent_gpu,
            overlay_gpu,
            debug_draw_gpu,
            lighting_gpu,
            ssao_gpu,
            reflection_gpu,
            post_gpu,
            gi_gpu,
        },
        ray_tracing,
    })
}

/// 退出时先等 GPU 空闲，再按 `init_chain!` 表的顺序逐个移除资源。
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
    // 光线求交自治包（字段序保 pipelines → targets → ray，早于 Context 拆除）。
    world.remove_resource::<RayTracingGpu>();
    // 初始化失败时资源从未插入，这里的移除都是空操作
    InitChain::remove_all(world);
    if had_vulkan {
        info!("[exit] 退出拆除完成：排空 → 自治 pass 包（含 ShadowGpu/IblGpu/OverlayGpu）→ 帧池/交换链 → 常驻表/资产池/上传器/计时器 → Context");
    }
}
/// 资源表：写成 `类型 => 字段` 的由创建链产出；只写类型的由别处插入，这里只负责拆除。
/// 表中顺序就是拆除顺序。
macro_rules! init_chain {
    ($($ty:ty $(=> $field:ident)?),* $(,)?) => {
        struct InitChain {
            $($($field: $ty,)?)*
        }

        impl InitChain {
            /// 全部插入 World，返回类型名清单供日志使用。
            fn insert_all(self, commands: &mut Commands) -> Vec<&'static str> {
                vec![$($({
                    commands.insert_resource(self.$field);
                    stringify!($ty)
                },)?)*]
            }

            /// 按表中顺序移除；不存在的资源直接跳过。
            fn remove_all(world: &mut World) {
                $(world.remove_resource::<$ty>();)*
            }
        }
    };
}

// 拆除顺序规则：谁引用了别人的布局/视图/池，谁就先拆；纯借用索引表 SetLayouts 最先移出，
// 随后是全部自治 pass 包 → 帧池/交换链 → 常驻表/池 → Context。
init_chain! {
    SetLayouts => set_layouts,
    VisibilityGpu => visibility_gpu,
    LightingGpu => lighting_gpu,
    SsaoGpu => ssao_gpu,
    ReflectionGpu => reflection_gpu,
    PostGpu => post_gpu,
    TransparentGpu => transparent_gpu,
    GiGpu => gi_gpu,
    GBufferGpu => gbuffer_gpu,
    ShadowGpu => shadow_gpu,
    IblGpu => ibl_gpu,
    OverlayGpu => overlay_gpu,
    DebugDrawGpu => debug_draw_gpu,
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
