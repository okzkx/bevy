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
    common::syntax::ResultTierExt,
    render::{
        AtlasGpu, BindlessTextureTable, BloomPipelines, BloomTargets, ClusterBuildPass,
        ColorScopePipelines, ColorScopeTargets, CompositePipeline, Context, CullPass,
        ExposurePipelines, ExposureTargets, FramePool, FrameUniformTable, GBufferPipeline,
        GBufferTargets, GiPipelines, GiSetLayout, GiSettings, GpuTimer, HizPyramid, IblEnvironment,
        ImageCache, IndirectPass, InstanceTable, LightClusterTable, LightStore, LodPass, MeshPool,
        OcclusionPass, OverlayPipeline, PresentTonemapPipeline, RayScene, RayTracingPipelines,
        RayTracingSettings, RayTracingTargets, ReflectionCompositePipeline, ReflectionCopyPipeline,
        ReflectionSettings, ReflectionTargets, ScgiTargets, SetLayouts, ShadowBuildPass,
        ShadowPipeline, ShadowTargets, SmaaPipelines, SmaaTargets, SsaoPipelines, SsaoSettings,
        SsaoTargets, SsrPipelines, SurfaceCacheConfig, SurfaceCacheTable, Swapchain,
        TransparentPasses,
        TransparentPipeline, TransparentTargets,
        UiVertexRing, Uploader, MAX_FRAMES_IN_FLIGHT, TABLE_CAPACITY,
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
    // draw_frame 的 RayTracingInput 全缺席、整段跳过。
    if let Some(extras) = ray_tracing {
        commands.insert_resource(extras.ray);
        commands.insert_resource(extras.targets);
        commands.insert_resource(extras.pipelines);
        names.extend(["RayScene", "RayTracingTargets", "RayTracingPipelines"]);
    }
    info!(
        "Vulkan 全链就绪（{MAX_FRAMES_IN_FLIGHT} 帧在飞，常驻表容量 {TABLE_CAPACITY}）：{}；清屏+剔除+遮挡+选档+组装+绘制自下一帧（Last）起",
        names.join(" + "),
    );
    Ok(())
}

/// 初始化链的产物：必选项进 [`InitChain`]（按表拆除），光线求交资源族可选。
struct VulkanBundle {
    chain: InitChain,
    ray_tracing: Option<RayTracingExtras>,
}

/// 光线求交资源族三件（设备支持才建）：求交器、调试图/统计/光线求交集、两条 compute 管线。
/// 拆除顺序 pipelines → targets → ray（后者被前者引用）。
struct RayTracingExtras {
    ray: RayScene,
    targets: RayTracingTargets,
    pipelines: RayTracingPipelines,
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
    let light_store = LightStore::new(&ctx, ctx.memory_contract())?;
    // 表面缓存（9.5）：布局先建（管线引用它，表重建不换）；表进程级、关态也建
    //（BRP 读数与运行期开局不需重建，显存 ≈30 MiB）
    let gi_set_layout = GiSetLayout::new(&ctx)?;
    let surface_cache_table =
        SurfaceCacheTable::new(&ctx, SurfaceCacheConfig::default(), gi_set_layout.raw())?;
    // 光线求交资源族：不支持时 None（视图中一切 光线求交资源缺席，帧路径整段跳过）
    let ray_scene = RayScene::new(&ctx)?;
    let ray_tracing_targets = match &ray_scene {
        Some(_) => Some(RayTracingTargets::new(&ctx, swapchain.extent)?),
        None => None,
    };

    // ---- 渲染目标：各渲染效果自己的资源族，向后续管线出借采样/数据布局 ----
    let depth_views: Vec<vk::ImageView> = (0..MAX_FRAMES_IN_FLIGHT)
        .map(|s| frame_pool.depth_view(s))
        .collect();
    let gbuffer_targets = GBufferTargets::new(&ctx, swapchain.extent, &depth_views)?;
    let light_ring_buffers: Vec<vk::Buffer> = (0..MAX_FRAMES_IN_FLIGHT)
        .map(|s| light_store.ring_buffer(s))
        .collect();
    let light_cluster_table = LightClusterTable::new(&ctx, swapchain.extent, &light_ring_buffers)?;
    let transparent_targets = TransparentTargets::new(&ctx)?;
    let shadow_targets = ShadowTargets::new(&ctx)?;
    let bloom_targets = BloomTargets::new(&ctx, swapchain.extent)?;
    // 自动曝光（独立显示段模块）：目标与 tonemap 的 set3 无关尺寸，只随帧槽
    let exposure_targets = ExposureTargets::new(&ctx)?;
    // 颜色校验（9.9）：bins 定长（与分辨率无关），描述符集等帧侧真实视图再写
    let color_scope_targets = ColorScopeTargets::new(&ctx)?;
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
    // 9.7.4 的 1/4 屏幕目标：它的描述符布局在这里建（与 GiSetLayout 同形，管线按它取用），
    // 目标图在首次 `ensure` 时按 swapchain 尺寸建
    let mut scgi_targets = ScgiTargets::new(&ctx)?;
    // 启动就按初始尺寸建一次：合成 pass 每帧都绑这张采样图（SCGI 关时也不读，但布局必须合法）
    scgi_targets.ensure(&ctx, swapchain.extent)?;
    // 10.2 SSAO：半/全分辨率 AO 目标随 swapchain 尺寸懒重建（布局与描述符池只建一次）。
    // 启动就建一次：合成 pass 每帧都要绑全分辨率 AO（关档绑 dummy，但布局必须合法）
    let mut ssao_targets = SsaoTargets::new(&ctx)?;
    ssao_targets.ensure(&ctx, swapchain.extent)?;
    // 10.3 SSR：本帧槽的 HDR 拷贝与半分辨率反射图随尺寸懒重建（布局与池只建一次）。
    // 启动就建一次：三段都按尺寸取视图，关档时目标不参与录制但描述符集必须存在
    let mut reflection_targets = ReflectionTargets::new(&ctx)?;
    // 启动按默认半分辨率建；若设置被改成全分辨率，下一帧 `ensure` 会按新 scale 重建。
    reflection_targets.ensure(&ctx, swapchain.extent, 2)?;
    let set_layouts = {
        let mut list = vec![
            bindless_texture_table.set_layout(),
            frame_uniform_table.set_layout(),
            instance_table.set_layout(),
            gbuffer_targets.sampled_layout(),
            light_cluster_table.set_layout(),
            transparent_targets.set_layout(),
            shadow_targets.set_layout(),
            bloom_targets.tex_layout(),
            bloom_targets.up_layout(),
            exposure_targets.layouts()[0],
            exposure_targets.layouts()[1],
            color_scope_targets.layout(),
            smaa_targets.layout_a(),
            smaa_targets.layout_b(),
            hiz_pyramid.occlusion_layout(),
            ibl_environment.set_layout(),
            gi_set_layout.set_layout(),
            scgi_targets.set_layout(),
            scgi_targets.sample_layout(),
            ssao_targets.storage_layout(),
            ssao_targets.sample_layout(),
            reflection_targets.march_layout(),
            reflection_targets.resolve_layout(),
            reflection_targets.sample_layout(),
        ];
        // 光线求交集布局只在 光线求交支持时存在（光线求交关没有可登记的句柄）
        if let Some(targets) = &ray_tracing_targets {
            list.push(targets.set_layout());
        }
        SetLayouts::new(list)?
    };
    set_layouts.name_all(&ctx);
    // 图形管线（PipelineHandle）：swapchain 输出格式已由 Swapchain::new 固定为常量
    let gbuffer_pipeline = GBufferPipeline::new(&ctx, &set_layouts)?;
    let shadow_pipeline = ShadowPipeline::new(&ctx, &set_layouts)?;
    let transparent_pipeline = TransparentPipeline::new(&ctx, &set_layouts)?;
    // overlay 不用深度，但深度格式仍在配方里声明
    let overlay_pipeline = OverlayPipeline::new(&ctx, &set_layouts)?;
    // 全屏管线（FullscreenPipeline）
    let composite_pipeline = CompositePipeline::new(&ctx, &set_layouts)?;
    let ssao_pipelines = SsaoPipelines::new(&ctx, &set_layouts)?;
    // 10.3 SSR：拷贝（全屏）、步进（compute）、反射合成（全屏）三条
    let reflection_copy_pipeline = ReflectionCopyPipeline::new(&ctx, &set_layouts)?;
    let ssr_pipelines = SsrPipelines::new(&ctx, &set_layouts)?;
    let reflection_composite_pipeline = ReflectionCompositePipeline::new(&ctx, &set_layouts)?;
    let bloom_pipelines = BloomPipelines::new(&ctx, &set_layouts)?;
    let smaa_pipelines = SmaaPipelines::new(&ctx, &set_layouts)?;
    // 自动曝光的测光/适应两条 compute（要在 tonemap 之前录，布局已登记）
    let exposure_pipelines = ExposurePipelines::new(&ctx, &set_layouts)?;
    // 颜色校验采样（9.9）：一条 compute，只写 bins 不改画面
    let color_scope_pipelines = ColorScopePipelines::new(&ctx, &set_layouts)?;
    // tonemap 输出存线性值，最后写屏幕时由 SRGB 视图做唯一一次 sRGB 编码
    let present_tonemap_pipeline = PresentTonemapPipeline::new(&ctx, &set_layouts)?;
    // Compute 管线（ComputePipeline）
    let cull_pass = CullPass::new(&ctx, &set_layouts)?;
    let indirect_pass = IndirectPass::new(&ctx, &set_layouts)?;
    let shadow_build_pass = ShadowBuildPass::new(&ctx, &set_layouts)?;
    let occlusion_pass = OcclusionPass::new(&ctx, &set_layouts)?;
    let lod_pass = LodPass::new(&ctx, &set_layouts)?;
    let cluster_build_pass = ClusterBuildPass::new(&ctx, &set_layouts)?;
    let transparent_passes = TransparentPasses::new(&ctx, &set_layouts)?;
    // 表面缓存七条管线（回收三件 + 播种 + 估计 + 调试视图两形态）；estimation 含
    // RayQueryKHR，只在光线求交支持的机器上建
    let gi_pipelines = GiPipelines::new(&ctx, &set_layouts, ray_scene.is_some())?;
    // 光线求交管线：只在设备支持时创建（光线求交集布局已登记）
    let ray_tracing_pipelines = match &ray_scene {
        Some(_) => Some(RayTracingPipelines::new(&ctx, &set_layouts)?),
        None => None,
    };
    // 光线求交三件成组：要么全有（ray 在某一方面非空），要么全无
    let ray_tracing = match (ray_scene, ray_tracing_targets, ray_tracing_pipelines) {
        (Some(ray), Some(targets), Some(pipelines)) => Some(RayTracingExtras {
            ray,
            targets,
            pipelines,
        }),
        _ => None,
    };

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
            light_store,
            gbuffer_targets,
            light_cluster_table,
            transparent_targets,
            shadow_targets,
            bloom_targets,
            exposure_targets,
            color_scope_targets,
            smaa_targets,
            hiz_pyramid,
            ibl_environment,
            gbuffer_pipeline,
            shadow_pipeline,
            transparent_pipeline,
            overlay_pipeline,
            composite_pipeline,
            ssao_pipelines,
            reflection_copy_pipeline,
            ssr_pipelines,
            reflection_composite_pipeline,
            bloom_pipelines,
            exposure_pipelines,
            color_scope_pipelines,
            smaa_pipelines,
            present_tonemap_pipeline,
            cull_pass,
            indirect_pass,
            shadow_build_pass,
            occlusion_pass,
            lod_pass,
            cluster_build_pass,
            transparent_passes,
            gi_pipelines,
            surface_cache_table,
            gi_set_layout,
            scgi_targets,
            ssao_targets,
            reflection_targets,
            // 表面缓存总开关恒插入（BRP gi_set/gi_stats 在关态也要回读数）
            gi_settings: GiSettings::default(),
            ssao_settings: SsaoSettings::default(),
            reflection_settings: ReflectionSettings::default(),
            // 光线求交总开关恒插入（BRP ray_tracing_set/ray_tracing_stats 在 光线求交关时也要回读数）
            ray_tracing_settings: RayTracingSettings {
                enabled: ray_tracing.is_some(),
                view: 0,
                debug: false,
            },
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
            Ok(()) => info!("退出排空：device_wait_idle 完成，队列无在飞工作"),
            Err(e) => warn!("退出排空失败（设备丢失？），继续按反序拆除: {e}"),
        }
    }
    // 光线求交三件不在 InitChain 表里（设备不支持时不存在）：按依赖反序显式拆除，
    // 且必须早于 Context（三者都持 Context 的 Device 句柄）。
    world.remove_resource::<RayTracingPipelines>();
    world.remove_resource::<RayTracingTargets>();
    world.remove_resource::<RayScene>();
    // 初始化失败时资源从未插入，这里的移除都是空操作
    InitChain::remove_all(world);
    if had_vulkan {
        info!("退出拆除完成：排空 → 帧级(帧池/UI 顶点环) → resize 级 → 管线(场景/overlay) → 资产级(池/上传/每帧 UBO/描述符表/贴图缓存/图集 graveyard) → 进程级");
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
    SsaoPipelines => ssao_pipelines,
    ReflectionCopyPipeline => reflection_copy_pipeline,
    SsrPipelines => ssr_pipelines,
    ReflectionCompositePipeline => reflection_composite_pipeline,
    PresentTonemapPipeline => present_tonemap_pipeline,
    BloomPipelines => bloom_pipelines,
    BloomTargets => bloom_targets,
    ExposurePipelines => exposure_pipelines,
    ExposureTargets => exposure_targets,
    ColorScopePipelines => color_scope_pipelines,
    ColorScopeTargets => color_scope_targets,
    SmaaPipelines => smaa_pipelines,
    SmaaTargets => smaa_targets,
    TransparentPipeline => transparent_pipeline,
    TransparentPasses => transparent_passes,
    ClusterBuildPass => cluster_build_pass,
    TransparentTargets => transparent_targets,
    LightClusterTable => light_cluster_table,
    LightStore => light_store,
    GiPipelines => gi_pipelines,
    SurfaceCacheTable => surface_cache_table,
    GiSetLayout => gi_set_layout,
    ScgiTargets => scgi_targets,
    SsaoTargets => ssao_targets,
    ReflectionTargets => reflection_targets,
    GiSettings => gi_settings,
    SsaoSettings => ssao_settings,
    ReflectionSettings => reflection_settings,
    GBufferTargets => gbuffer_targets,
    FramePool => frame_pool,
    UiVertexRing => ui_vertex_ring,
    Swapchain => swapchain,
    OverlayPipeline => overlay_pipeline,
    GBufferPipeline => gbuffer_pipeline,
    CullPass => cull_pass,
    IndirectPass => indirect_pass,
    LodPass => lod_pass,
    ShadowBuildPass => shadow_build_pass,
    ShadowPipeline => shadow_pipeline,
    ShadowTargets => shadow_targets,
    InstanceTable => instance_table,
    RayTracingSettings => ray_tracing_settings,
    Uploader => uploader,
    MeshPool => mesh_pool,
    FrameUniformTable => frame_uniform_table,
    BindlessTextureTable => bindless_texture_table,
    ImageCache => image_cache,
    AtlasGpu, // 由 overlay 插入，不归创建链
    GpuTimer => gpu_timer,
    Context => ctx,
}
