//! 骨架核心、皮肤与末段调试工具壳全部 13 个自治 GPU 功能包的唯一权威装配与生命周期清单。
//!
//! 把原本分散在 `driver/vulkan_lifecycle.rs`（阶段 A/B 创建与反序拆除）、`driver/resize.rs`
//! （12 项子系统缩放重建）和 `driver/shader_reload/shader_reloader.rs`（13 个包热重载）的
//! 三份手工点名表收口为单一真源，保证三处顺序、可选光追退化与拆除依赖完全同源：
//! - 装配与 resize/reload 序：**骨架核心 → 皮肤核心渲染 → 末段调试工具壳**；
//! - 退出拆除序：严格反序（**末段调试工具壳 → 皮肤核心渲染 → 骨架核心**），且早于帧池/交换链/常驻池。

use ash::vk;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::common::error::{Result, VulkanError};
use crate::render::core::binding::set_layout::SetLayouts;
use crate::render::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use crate::render::core::device::transfer::Uploader;
use crate::render::core::pipeline::pipeline_reloader::PipelineReloader;
use crate::render::core::pipeline::render_pack_lifecycle::{
    RenderPackLifecycle, RenderPackTier, ResizeContext,
};
use crate::render::feature_pass::RenderFeatureHost;
use crate::render::passes::{
    debug_draw::{DebugDrawGpu, DebugDrawStage},
    gbuffer::{GBufferGpu, GBufferStage},
    gi::{GiGpu, GiStage},
    ibl::{IblGpu, IblStage},
    lighting::{LightingGpu, LightingStage},
    overlay::OverlayGpu,
    post::{PostGpu, PostStage},
    ray_tracing::{RayTracingGpu, RayTracingStage},
    reflection::{ReflectionFeature, ReflectionStage},
    shadow::{ShadowGpu, ShadowStage},
    ssao::{SsaoGpu, SsaoStage},
    transparent::{TransparentGpu, TransparentStage},
    visibility::{VisibilityGpu, VisibilityStage},
};
use crate::render::resident::tables::{
    bindless_texture_table::BindlessTextureTable, frame_uniform_table::FrameUniformTable,
    instance_table::InstanceTable,
};

use super::frame_pool::FramePool;

/// 全部直管核心 GPU 功能包的静态层级清单（按 骨架核心 → 皮肤 → 末段调试工具壳 排列；
/// 已迁入统一 `RenderFeatureHost` 的皮肤包不再重复登记在此）。
pub const CORE_PACK_MANIFEST: &[(&str, RenderPackTier)] = &[
    // 层 1 · 骨架核心（5 包，含可选硬件光追公共底座）
    ("RayTracingGpu", RenderPackTier::Skeleton),
    ("VisibilityGpu", RenderPackTier::Skeleton),
    ("GBufferGpu", RenderPackTier::Skeleton),
    ("LightingGpu", RenderPackTier::Skeleton),
    ("TransparentGpu", RenderPackTier::Skeleton),
    // 层 2 · 皮肤：尚未迁入独立通道范式的核心基础渲染（5 包）
    ("IblGpu", RenderPackTier::Skin),
    ("ShadowGpu", RenderPackTier::Skin),
    ("GiGpu", RenderPackTier::Skin),
    ("SsaoGpu", RenderPackTier::Skin),
    ("PostGpu", RenderPackTier::Skin),
    // 末段 · 开发调试与交互工具壳（2 包）
    ("DebugDrawGpu", RenderPackTier::DebugShell),
    ("OverlayGpu", RenderPackTier::DebugShell),
];

/// 初始化阶段 A/B 产出的直管核心 GPU 功能包（显式按三层分组，供一次性插入 World）。
pub struct CoreRenderPacks {
    // ---- 层 1 · 骨架核心 ----
    ray_tracing: Option<RayTracingGpu>,
    visibility: VisibilityGpu,
    gbuffer: GBufferGpu,
    lighting: LightingGpu,
    transparent: TransparentGpu,
    // ---- 层 2 · 皮肤（剩余待迁） ----
    ibl: IblGpu,
    shadow: ShadowGpu,
    gi: GiGpu,
    ssao: SsaoGpu,
    post: PostGpu,
    // ---- 末段 · 调试工具壳 ----
    debug_draw: DebugDrawGpu,
    overlay: OverlayGpu,
}

impl CoreRenderPacks {
    /// 统一两阶段初始化（阶段 A 建目标并汇总全部 `SetLayouts` → 阶段 B 装配全部管线与 GPU 包）。
    ///
    /// # Errors
    /// 任一阶段 A 目标/布局或阶段 B 管线创建失败（已建部分由 Rust 栈反序自动析构，零泄漏）。
    #[expect(
        clippy::too_many_arguments,
        reason = "统一阶段 A/B 装配一次性接入全部常驻底座表与统一托管器，拆参数束徒增样板"
    )]
    pub fn init_all(
        ctx: &Context,
        uploader: &mut Uploader,
        frame_pool: &FramePool,
        frame_uniform_table: &FrameUniformTable,
        bindless_texture_table: &BindlessTextureTable,
        instance_table: &InstanceTable,
        extent: vk::Extent2D,
        feature_host: &mut RenderFeatureHost,
    ) -> Result<(Self, SetLayouts)> {
        let depth_views: Vec<vk::ImageView> = (0..MAX_FRAMES_IN_FLIGHT)
            .map(|s| frame_pool.depth_view(s))
            .collect();
        let depth_images: Vec<vk::Image> = (0..MAX_FRAMES_IN_FLIGHT)
            .map(|s| frame_pool.depth_image(s))
            .collect();

        // —— 阶段 A：建渲染目标并收集描述符集布局（骨架 → 皮肤 → 调试壳）——
        let ray_tracing_stage = RayTracingStage::try_new(ctx, extent)?;
        let visibility_stage = VisibilityStage::new(ctx, extent, &depth_images)?;
        let gbuffer_stage = GBufferStage::new(ctx, extent, &depth_views)?;
        let lighting_stage = LightingStage::new(ctx, extent)?;
        let transparent_stage = TransparentStage::new(ctx)?;

        let ibl_stage = IblStage::new(ctx, frame_uniform_table)?;
        let shadow_stage = ShadowStage::new(ctx, extent)?;
        let gi_stage = GiStage::new(ctx, extent)?;
        let ssao_stage = SsaoStage::new(ctx, extent)?;
        let reflection_stage = ReflectionStage::new(ctx, extent)?;
        // 后处理阶段 A 含 SMAA 查找表上传（构造内当场等完）
        let post_stage = PostStage::new(ctx, uploader, extent)?;

        let debug_draw_stage = DebugDrawStage::new(ctx)?;

        let set_layouts = {
            let mut list = vec![
                bindless_texture_table.set_layout(),
                frame_uniform_table.set_layout(),
                instance_table.set_layout(),
                visibility_stage.occlusion_layout(),
                gbuffer_stage.sampled_layout(),
                lighting_stage.set_layout(),
                transparent_stage.set_layout(),
                ibl_stage.set_layout(),
            ];
            if let Some(stage) = &ray_tracing_stage {
                list.extend_from_slice(&stage.layouts());
            }
            list.extend_from_slice(&shadow_stage.layouts());
            list.extend_from_slice(&gi_stage.layouts());
            list.extend_from_slice(&ssao_stage.layouts());
            list.extend_from_slice(&reflection_stage.layouts());
            list.extend_from_slice(&post_stage.layouts());
            list.extend_from_slice(&debug_draw_stage.layouts());
            SetLayouts::new(list)?
        };
        set_layouts.name_all(ctx);

        // —— 阶段 B：接入全局 SetLayouts 装配全部自治 GPU 包 ——
        let rt_available = ray_tracing_stage.is_some();
        let ray_tracing = ray_tracing_stage
            .map(|stage| stage.finish(ctx, &set_layouts))
            .transpose()?;
        let visibility = visibility_stage.finish(ctx, &set_layouts)?;
        let gbuffer = gbuffer_stage.finish(ctx, &set_layouts)?;
        let lighting = lighting_stage.finish(ctx, &set_layouts)?;
        let transparent = transparent_stage.finish(ctx, &set_layouts)?;

        let ibl = ibl_stage.finish(ctx)?;
        let shadow = shadow_stage.finish(ctx, &set_layouts, rt_available)?;
        let gi = gi_stage.finish(ctx, &set_layouts, rt_available)?;
        let ssao = ssao_stage.finish(ctx, &set_layouts)?;
        let reflection_feature = ReflectionFeature::from_stage(reflection_stage, ctx, &set_layouts)?;
        feature_host
            .register(Box::new(reflection_feature))
            .map_err(|e| VulkanError::Init(format!("注册皮肤 ReflectionFeature 失败: {e}")))?;
        let post = post_stage.finish(ctx, &set_layouts)?;

        let debug_draw = debug_draw_stage.finish(ctx, &set_layouts)?;
        let overlay = OverlayGpu::new(ctx, &set_layouts)?;

        Ok((
            Self {
                ray_tracing,
                visibility,
                gbuffer,
                lighting,
                transparent,
                ibl,
                shadow,
                gi,
                ssao,
                post,
                debug_draw,
                overlay,
            },
            set_layouts,
        ))
    }

    /// 当前设备是否支持并已就绪硬件光线求交公共底座。
    #[must_use]
    pub fn ray_tracing_available(&self) -> bool {
        self.ray_tracing.is_some()
    }

    /// 将全部 13 个自治 GPU 包逐一插入 World（保留各模块与面板的独立只读资源查询能力），
    /// 返回已插入的包名清单供启动日志汇报。
    pub fn insert_all(self, commands: &mut Commands) -> Vec<&'static str> {
        let mut names = Vec::with_capacity(13);
        if let Some(rt) = self.ray_tracing {
            names.push(rt.pack_name());
            commands.insert_resource(rt);
        }
        macro_rules! push_pack {
            ($field:expr) => {{
                let pack = $field;
                names.push(pack.pack_name());
                commands.insert_resource(pack);
            }};
        }
        push_pack!(self.visibility);
        push_pack!(self.gbuffer);
        push_pack!(self.lighting);
        push_pack!(self.transparent);
        push_pack!(self.ibl);
        push_pack!(self.shadow);
        push_pack!(self.gi);
        push_pack!(self.ssao);
        push_pack!(self.post);
        push_pack!(self.debug_draw);
        push_pack!(self.overlay);
        names
    }

    /// 按严格反序（末段调试壳 → 皮肤 → 骨架）从 World 移除全部直管核心 GPU 包。
    /// 调用方须先完成 `device_wait_idle` 并在之后拆除 `FramePool` / `Swapchain` / 常驻池 / `Context`。
    pub fn remove_all(world: &mut World) {
        // 末段 · 调试工具壳
        world.remove_resource::<OverlayGpu>();
        world.remove_resource::<DebugDrawGpu>();
        // 层 2 · 皮肤
        world.remove_resource::<PostGpu>();
        world.remove_resource::<SsaoGpu>();
        world.remove_resource::<GiGpu>();
        world.remove_resource::<ShadowGpu>();
        world.remove_resource::<IblGpu>();
        // 层 1 · 骨架核心
        world.remove_resource::<TransparentGpu>();
        world.remove_resource::<LightingGpu>();
        world.remove_resource::<GBufferGpu>();
        world.remove_resource::<VisibilityGpu>();
        world.remove_resource::<RayTracingGpu>();
    }
}

/// 直管核心 GPU 包的可变借用视图（统一驱动 resize / shader hot-reload，消除多处手工点名）。
pub struct CoreRenderPacksBorrow<'a> {
    pub ray_tracing: Option<&'a mut RayTracingGpu>,
    pub visibility: &'a mut VisibilityGpu,
    pub gbuffer: &'a mut GBufferGpu,
    pub lighting: &'a mut LightingGpu,
    pub transparent: &'a mut TransparentGpu,
    pub ibl: &'a mut IblGpu,
    pub shadow: &'a mut ShadowGpu,
    pub gi: &'a mut GiGpu,
    pub ssao: &'a mut SsaoGpu,
    pub post: &'a mut PostGpu,
    pub debug_draw: &'a mut DebugDrawGpu,
    pub overlay: &'a mut OverlayGpu,
}

impl CoreRenderPacksBorrow<'_> {
    /// 按确定顺序（骨架 → 皮肤 → 调试工具壳）逐一访问全部在场核心 GPU 包。
    fn for_each_mut(
        &mut self,
        mut visit: impl FnMut(&mut dyn RenderPackLifecycle) -> Result<()>,
    ) -> Result<()> {
        if let Some(rt) = self.ray_tracing.as_deref_mut() {
            visit(rt)?;
        }
        visit(self.visibility)?;
        visit(self.gbuffer)?;
        visit(self.lighting)?;
        visit(self.transparent)?;
        visit(self.ibl)?;
        visit(self.shadow)?;
        visit(self.gi)?;
        visit(self.ssao)?;
        visit(self.post)?;
        visit(self.debug_draw)?;
        visit(self.overlay)?;
        Ok(())
    }

    /// 统一窗口缩放重建（前提：调用方已完成唯一 1 次 `device_wait_idle` 且已重建 Swapchain 与深度附件）。
    /// 返回本次参与生命周期回调的在场包数量。
    pub fn resize_all_idle(&mut self, rc: &ResizeContext<'_>) -> Result<usize> {
        let mut count = 0usize;
        self.for_each_mut(|pack| {
            pack.resize_idle(rc)
                .map_err(|e| VulkanError::Init(format!("{} resize 重建失败: {e}", pack.pack_name())))?;
            count += 1;
            Ok(())
        })?;
        Ok(count)
    }

    /// 统一着色器热重载管线重建（前提：调用方已完成唯一 1 次 `device_wait_idle`）。
    pub fn reload_all_pipelines_idle(&mut self, reloader: &mut PipelineReloader<'_>) -> Result<()> {
        self.for_each_mut(|pack| pack.reload_pipelines_idle(reloader))
    }
}

/// Bevy 系统侧一键借用全部直管核心 GPU 包的 `SystemParam`（供热重载驱动与生命周期系统直接消费）。
#[derive(SystemParam)]
pub struct CoreRenderPacksMut<'w> {
    pub ray_tracing: Option<ResMut<'w, RayTracingGpu>>,
    pub visibility: ResMut<'w, VisibilityGpu>,
    pub gbuffer: ResMut<'w, GBufferGpu>,
    pub lighting: ResMut<'w, LightingGpu>,
    pub transparent: ResMut<'w, TransparentGpu>,
    pub ibl: ResMut<'w, IblGpu>,
    pub shadow: ResMut<'w, ShadowGpu>,
    pub gi: ResMut<'w, GiGpu>,
    pub ssao: ResMut<'w, SsaoGpu>,
    pub post: ResMut<'w, PostGpu>,
    pub debug_draw: ResMut<'w, DebugDrawGpu>,
    pub overlay: ResMut<'w, OverlayGpu>,
}

impl CoreRenderPacksMut<'_> {
    /// 转为通用可变借用视图，复用同一份 `resize_all_idle` / `reload_all_pipelines_idle` 驱动逻辑。
    pub fn as_borrow_mut(&mut self) -> CoreRenderPacksBorrow<'_> {
        CoreRenderPacksBorrow {
            ray_tracing: self.ray_tracing.as_deref_mut(),
            visibility: &mut self.visibility,
            gbuffer: &mut self.gbuffer,
            lighting: &mut self.lighting,
            transparent: &mut self.transparent,
            ibl: &mut self.ibl,
            shadow: &mut self.shadow,
            gi: &mut self.gi,
            ssao: &mut self.ssao,
            post: &mut self.post,
            debug_draw: &mut self.debug_draw,
            overlay: &mut self.overlay,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn core_pack_manifest_covers_all_direct_packs_in_tier_order() {
        assert_eq!(CORE_PACK_MANIFEST.len(), 12);
        let unique: HashSet<&str> = CORE_PACK_MANIFEST.iter().map(|(n, _)| *n).collect();
        assert_eq!(unique.len(), 12, "核心包名不得重复");

        // 确认严格按 Skeleton → Skin → DebugShell 分段递增
        let tier_rank = |t: RenderPackTier| match t {
            RenderPackTier::Skeleton => 0u8,
            RenderPackTier::Skin => 1,
            RenderPackTier::Clothes => 2,
            RenderPackTier::DebugShell => 3,
        };
        for pair in CORE_PACK_MANIFEST.windows(2) {
            assert!(
                tier_rank(pair[0].1) <= tier_rank(pair[1].1),
                "核心包清单层级顺序倒挂：{}({:?}) 在 {}({:?}) 之前",
                pair[0].0,
                pair[0].1,
                pair[1].0,
                pair[1].1
            );
        }
    }
}
