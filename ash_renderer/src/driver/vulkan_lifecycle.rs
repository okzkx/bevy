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
        AtlasGpu, BindlessTextureTable, BloomPipelines, BloomTargets, ClusterBuildPass,
        ColorGradingTargets, ColorScopePipelines, ColorScopeTargets, CompositePipeline, Context,
        CullPass, ExposurePipelines, ExposureTargets, FramePool, FrameUniformTable,
        GBufferPipeline, GBufferTargets, GiGpu, GiStage, GpuTimer, HizPyramid, IblEnvironment,
        ImageCache, IndirectPass, InstanceTable, LightClusterTable, LodPass, MeshPool,
        OcclusionPass, OverlayPipeline, PresentTonemapPipeline, RayTracingGpu, RayTracingSettings,
        RayTracingStage, ReflectionGpu, ReflectionStage, SetLayouts, ShadowGpu, ShadowStage,
        SmaaPipelines, SmaaTargets, SsaoGpu, SsaoStage, Swapchain, TransparentPasses,
        TransparentPipeline, TransparentTargets, UiVertexRing, Uploader, MAX_FRAMES_IN_FLIGHT,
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
    // 光线求交资源族只在设备支持时存在（RayScene::new 返回 None）：不支持就没有这三个资源，
    // draw_frame 的 RayTracingInput 全缺席、整段跳过；设置已由 register_feature_settings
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
        &ctx.device,
        ctx.memory_contract(),
        ctx.transfer_queue_family_index,
        ctx.transfer_queue,
        ctx.queue_family_index,
        ctx.queue,
        1024 * 1024, // 暂存区 1MB
        2,           // 上传槽数
    )?;
    let ui_vertex_ring = UiVertexRing::new(&ctx)?;
    let frame_uniform_table = FrameUniformTable::new(&ctx.device, ctx.memory_contract())?;
    // 设备不支持时间戳查询时自动停用，不影响渲染
    let gpu_timer = GpuTimer::new(&ctx)?;

    // ---- GPU 常驻资源：先建池/缓存，再建 GPU 表；FrameUniformTable 已在帧级阶段创建 ----
    let ray_tracing_enabled = ctx.ray_tracing_support().enabled();
    let mesh_pool = MeshPool::new(
        &ctx.device,
        ctx.memory_contract(),
        &ctx.sharing_families(),
        ray_tracing_enabled,
    );
    let image_cache = ImageCache::default();
    // 会提交上传（构造内当场等完）：0 号槽的白色兜底贴图
    let bindless_texture_table = BindlessTextureTable::new(
        &ctx.device,
        &ctx.instance,
        ctx.physical_device,
        ctx.memory_contract(),
        &mut uploader,
        ctx.queue_family_index,
        TABLE_CAPACITY,
        ctx.max_sampler_anisotropy(),
    )?;
    let instance_table = InstanceTable::new(
        &ctx.device,
        ctx.memory_contract(),
        &ctx.sharing_families(),
        ray_tracing_enabled,
    )?;
    // 表面缓存：阶段 A 建布局、默认规格常驻表与初始尺寸的 SCGI 1/4 目标
    let gi_stage = GiStage::new(&ctx, swapchain.extent)?;
    // 光线求交资源族：不支持时 None（整段跳过）
    let ray_tracing_stage = RayTracingStage::try_new(&ctx, swapchain.extent)?;

    // ---- 渲染目标：各渲染效果自己的资源族，向后续管线出借采样/数据布局 ----
    let depth_views: Vec<vk::ImageView> = (0..MAX_FRAMES_IN_FLIGHT)
        .map(|s| frame_pool.depth_view(s))
        .collect();
    let gbuffer_targets = GBufferTargets::new(&ctx, swapchain.extent, &depth_views)?;
    let light_cluster_table = LightClusterTable::new(&ctx, swapchain.extent)?;
    let transparent_targets = TransparentTargets::new(&ctx)?;
    let shadow_stage = ShadowStage::new(&ctx)?;
    let bloom_targets = BloomTargets::new(&ctx, swapchain.extent)?;
    // 自动曝光（独立显示段模块）：目标与 tonemap 的 set3 无关尺寸，只随帧槽
    let exposure_targets = ExposureTargets::new(&ctx)?;
    // 颜色校验：bins 定长（与分辨率无关），描述符集等帧侧真实视图再写
    let color_scope_targets = ColorScopeTargets::new(&ctx)?;
    // 显示域校色：参数 UBO 环与描述符集（只随帧槽，不随尺寸）
    let color_grading_targets = ColorGradingTargets::new(&ctx)?;
    // 会提交上传（构造内当场等完）：两张查找表贴图
    let smaa_targets = SmaaTargets::new(&ctx, &mut uploader, swapchain.extent)?;
    let depth_images: Vec<vk::Image> = (0..MAX_FRAMES_IN_FLIGHT)
        .map(|s| frame_pool.depth_image(s))
        .collect();
    let hiz_pyramid = HizPyramid::new(&ctx, swapchain.extent, &depth_images)?;
    // 环境光照资源族（进程级，不随 swapchain 重建）：捕获 set 直接绑帧 UBO，所以要在
    // 帧 UBO 表之后建
    let ibl_environment = IblEnvironment::new(&ctx, &frame_uniform_table)?;

    // ---- 管线：无状态，只借 GPU 表与渲染目标提供的描述符布局。各布局先登记进
    // SetLayouts，各管线按自己的布局配方取用并与 shader ABI 对账。声明的附件格式必须和实际
    // 渲染用的附件完全一致，否则验证层报 VUID-08914 ----
    // SSAO：半/全分辨率 AO 目标随 swapchain 尺寸懒重建（布局与描述符池只建一次）。
    // 启动就建一次：合成 pass 每帧都要绑全分辨率 AO（关档绑 dummy，但布局必须合法）
    let ssao_stage = SsaoStage::new(&ctx, swapchain.extent)?;
    // SSR：阶段 A 建反射目标（默认半分辨率 scale = 2）
    let reflection_stage = ReflectionStage::new(&ctx, swapchain.extent)?;
    let set_layouts = {
        let mut list = vec![
            bindless_texture_table.set_layout(),
            frame_uniform_table.set_layout(),
            instance_table.set_layout(),
            gbuffer_targets.sampled_layout(),
            light_cluster_table.set_layout(),
            transparent_targets.set_layout(),
            shadow_stage.set_layout(),
            bloom_targets.tex_layout(),
            bloom_targets.up_layout(),
            exposure_targets.layouts()[0],
            exposure_targets.layouts()[1],
            color_scope_targets.layout(),
            color_grading_targets.layout(),
            smaa_targets.layout_a(),
            smaa_targets.layout_b(),
            hiz_pyramid.occlusion_layout(),
            ibl_environment.set_layout(),
            gi_stage.layouts()[0],
            gi_stage.layouts()[1],
            gi_stage.layouts()[2],
            ssao_stage.layouts()[0],
            ssao_stage.layouts()[1],
            reflection_stage.layouts()[0],
            reflection_stage.layouts()[1],
            reflection_stage.layouts()[2],
        ];
        // 光线求交集布局只在光线求交支持时存在
        if let Some(stage) = &ray_tracing_stage {
            list.push(stage.set_layout());
        }
        SetLayouts::new(list)?
    };
    set_layouts.name_all(&ctx);
    // 图形管线（PipelineHandle）：swapchain 输出格式已由 Swapchain::new 固定为常量
    let gbuffer_pipeline = GBufferPipeline::new(&ctx, &set_layouts)?;
    let shadow_gpu = shadow_stage.finish(&ctx, &set_layouts)?;
    let transparent_pipeline = TransparentPipeline::new(&ctx, &set_layouts)?;
    // overlay 不用深度，但深度格式仍在配方里声明
    let overlay_pipeline = OverlayPipeline::new(&ctx, &set_layouts)?;
    // 全屏管线（FullscreenPipeline）
    let composite_pipeline = CompositePipeline::new(&ctx, &set_layouts)?;
    let ssao_gpu = ssao_stage.finish(&ctx, &set_layouts)?;
    let reflection_gpu = reflection_stage.finish(&ctx, &set_layouts)?;
    let bloom_pipelines = BloomPipelines::new(&ctx, &set_layouts)?;
    let smaa_pipelines = SmaaPipelines::new(&ctx, &set_layouts)?;
    // 自动曝光的测光/适应两条 compute（要在 tonemap 之前录，布局已登记）
    let exposure_pipelines = ExposurePipelines::new(&ctx, &set_layouts)?;
    // 颜色校验采样：一条 compute，只写 bins 不改画面
    let color_scope_pipelines = ColorScopePipelines::new(&ctx, &set_layouts)?;
    // tonemap 输出存线性值，最后写屏幕时由 SRGB 视图做唯一一次 sRGB 编码
    let present_tonemap_pipeline = PresentTonemapPipeline::new(&ctx, &set_layouts)?;
    // Compute 管线（ComputePipeline）
    let cull_pass = CullPass::new(&ctx, &set_layouts)?;
    let indirect_pass = IndirectPass::new(&ctx, &set_layouts)?;
    let occlusion_pass = OcclusionPass::new(&ctx, &set_layouts)?;
    let lod_pass = LodPass::new(&ctx, &set_layouts)?;
    let cluster_build_pass = ClusterBuildPass::new(&ctx, &set_layouts)?;
    let transparent_passes = TransparentPasses::new(&ctx, &set_layouts)?;
    // 表面缓存自治包（含管线、常驻表、SCGI 目标与布局）；estimation 含 RayQueryKHR，只在光线求交支持时建
    let gi_gpu = gi_stage.finish(&ctx, &set_layouts, ray_tracing_stage.is_some())?;
    // 光线求交自治包：只在设备支持时创建
    let ray_tracing = ray_tracing_stage
        .map(|stage| stage.finish(&ctx, &set_layouts))
        .transpose()?;

    Ok(VulkanBundle {
        chain: InitChain {
            ctx,
            swapchain,
            frame_pool,
            uploader,
            ui_vertex_ring,
            frame_uniform_table,
            gpu_timer,
            mesh_pool,
            image_cache,
            bindless_texture_table,
            instance_table,
            gbuffer_targets,
            light_cluster_table,
            transparent_targets,
            bloom_targets,
            exposure_targets,
            color_scope_targets,
            color_grading_targets,
            smaa_targets,
            hiz_pyramid,
            ibl_environment,
            gbuffer_pipeline,
            shadow_gpu,
            transparent_pipeline,
            overlay_pipeline,
            composite_pipeline,
            ssao_gpu,
            reflection_gpu,
            bloom_pipelines,
            exposure_pipelines,
            color_scope_pipelines,
            smaa_pipelines,
            present_tonemap_pipeline,
            cull_pass,
            indirect_pass,
            occlusion_pass,
            lod_pass,
            cluster_build_pass,
            transparent_passes,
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
        info!("[exit] 退出拆除完成：排空 → 帧级(帧池/UI 顶点环) → resize 级 → 管线(场景/overlay) → 资产级(池/上传/每帧 UBO/描述符表/贴图缓存/图集 graveyard) → 进程级");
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

// 拆除顺序规则：谁用了别人的东西（layout、视图等），谁就先拆；Context 最后拆。
init_chain! {
    OcclusionPass => occlusion_pass,
    HizPyramid => hiz_pyramid,
    IblEnvironment => ibl_environment,
    CompositePipeline => composite_pipeline,
    SsaoGpu => ssao_gpu,
    ReflectionGpu => reflection_gpu,
    PresentTonemapPipeline => present_tonemap_pipeline,
    BloomPipelines => bloom_pipelines,
    BloomTargets => bloom_targets,
    ExposurePipelines => exposure_pipelines,
    ExposureTargets => exposure_targets,
    ColorScopePipelines => color_scope_pipelines,
    ColorScopeTargets => color_scope_targets,
    ColorGradingTargets => color_grading_targets,
    SmaaPipelines => smaa_pipelines,
    SmaaTargets => smaa_targets,
    TransparentPipeline => transparent_pipeline,
    TransparentPasses => transparent_passes,
    ClusterBuildPass => cluster_build_pass,
    TransparentTargets => transparent_targets,
    LightClusterTable => light_cluster_table,
    GiGpu => gi_gpu,
    GBufferTargets => gbuffer_targets,
    FramePool => frame_pool,
    UiVertexRing => ui_vertex_ring,
    Swapchain => swapchain,
    OverlayPipeline => overlay_pipeline,
    GBufferPipeline => gbuffer_pipeline,
    CullPass => cull_pass,
    IndirectPass => indirect_pass,
    LodPass => lod_pass,
    ShadowGpu => shadow_gpu,
    InstanceTable => instance_table,
    Uploader => uploader,
    MeshPool => mesh_pool,
    FrameUniformTable => frame_uniform_table,
    BindlessTextureTable => bindless_texture_table,
    ImageCache => image_cache,
    AtlasGpu, // 由 overlay 插入，不归创建链
    GpuTimer => gpu_timer,
    Context => ctx,
}
