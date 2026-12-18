//! 骨架核心与末段调试工具壳全部直管自治 GPU 功能包的唯一权威装配与生命周期清单。
//!
//! 把原本分散在 `driver/vulkan_lifecycle.rs`（阶段 A/B 创建与反序拆除）、`driver/resize.rs`
//! （缩放重建）和 `driver/shader_reload/shader_reloader.rs`（热重载）的
//! 三份手工点名表收口为单一真源，保证三处顺序、可选光追退化与拆除依赖完全同源：
//! - 装配与 resize/reload 序：**骨架核心（6 包）→ 末段调试工具壳（2 包）**（全部 5 个独立核心皮肤包由 `RenderFeatureHost` 统一托管）；
//! - 退出拆除序：严格反序（**末段调试工具壳 → 骨架核心**），且晚于 `RenderFeatureHost`（先脱衣服再拆皮肤）与 `SetLayouts`、早于帧池/交换链/常驻池。

use ash::vk;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::binding::set_layout::{SetLayout, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use ash_render_core::core::device::transfer::Uploader;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::core::pipeline::render_pack_lifecycle::{
    RenderPackLifecycle, RenderPackTier, ResizeContext,
};
use crate::{
    debug_draw::{DebugDrawGpu, DebugDrawStage},
    gbuffer::{GBufferGpu, GBufferStage},
    lighting::{LightingGpu, LightingStage},
    overlay::OverlayGpu,
    post::{PostGpu, PostStage},
    ray_tracing::{RayTracingGpu, RayTracingStage},
    transparent::{TransparentGpu, TransparentStage},
    visibility::{VisibilityGpu, VisibilityStage},
};
use ash_render_core::resident::tables::{
    bindless_texture_table::BindlessTextureTable, frame_uniform_table::FrameUniformTable,
    instance_table::InstanceTable,
};

use super::frame_pool::FramePool;

/// 全部直管核心 GPU 功能包的静态层级清单（按 骨架核心 → 末段调试工具壳 排列；
/// 全部 5 个独立核心皮肤包均托管于 `RenderFeatureHost`，不再登记在此）。
pub const CORE_PACK_MANIFEST: &[(&str, RenderPackTier)] = &[
    // 层 1 · 骨架核心（6 包：含可选硬件光追底座与零拷贝呈现出口 PostGpu）
    ("RayTracingGpu", RenderPackTier::Skeleton),
    ("VisibilityGpu", RenderPackTier::Skeleton),
    ("GBufferGpu", RenderPackTier::Skeleton),
    ("LightingGpu", RenderPackTier::Skeleton),
    ("TransparentGpu", RenderPackTier::Skeleton),
    ("PostGpu", RenderPackTier::Skeleton),
    // 末段 · 开发调试与交互工具壳（2 包）
    ("DebugDrawGpu", RenderPackTier::DebugShell),
    ("OverlayGpu", RenderPackTier::DebugShell),
];

/// 初始化阶段 A/B 产出的直管核心 GPU 功能包（显式按 骨架核心 → 调试壳 分组，供一次性插入 World）。
pub struct CoreRenderPacks {
    // ---- 层 1 · 骨架核心 ----
    ray_tracing: Option<RayTracingGpu>,
    visibility: VisibilityGpu,
    gbuffer: GBufferGpu,
    lighting: LightingGpu,
    transparent: TransparentGpu,
    post: PostGpu,
    // ---- 末段 · 调试工具壳 ----
    debug_draw: DebugDrawGpu,
    overlay: OverlayGpu,
}

/// 骨架核心（6 包）与调试壳（1 阶段 A 包）的阶段 A 临时承载束，零皮肤层依赖。
pub struct CoreRenderStages {
    ray_tracing: Option<RayTracingStage>,
    visibility: VisibilityStage,
    gbuffer: GBufferStage,
    lighting: LightingStage,
    transparent: TransparentStage,
    post: PostStage,
    debug_draw: DebugDrawStage,
}

impl CoreRenderStages {
    /// 阶段 A：创建骨架核心与调试壳全部目标附件与描述符集布局。
    ///
    /// # Errors
    /// 任一阶段 A 目标或布局创建失败（已建部分由 Rust 栈反序自动析构，零泄漏）。
    pub fn new(
        ctx: &Context,
        uploader: &mut Uploader,
        frame_pool: &FramePool,
        extent: vk::Extent2D,
    ) -> Result<Self> {
        let depth_views: Vec<vk::ImageView> = (0..MAX_FRAMES_IN_FLIGHT)
            .map(|s| frame_pool.depth_view(s))
            .collect();
        let depth_images: Vec<vk::Image> = (0..MAX_FRAMES_IN_FLIGHT)
            .map(|s| frame_pool.depth_image(s))
            .collect();

        let ray_tracing = RayTracingStage::try_new(ctx, extent)?;
        let visibility = VisibilityStage::new(ctx, extent, &depth_images)?;
        let gbuffer = GBufferStage::new(ctx, extent, &depth_views)?;
        let lighting = LightingStage::new(ctx, extent)?;
        let transparent = TransparentStage::new(ctx)?;
        // 后处理阶段 A 含 SMAA 查找表上传（构造内当场等完）
        let post = PostStage::new(ctx, uploader, extent)?;
        let debug_draw = DebugDrawStage::new(ctx)?;

        Ok(Self {
            ray_tracing,
            visibility,
            gbuffer,
            lighting,
            transparent,
            post,
            debug_draw,
        })
    }

    /// 当前设备是否支持并已就绪硬件光线求交公共底座。
    #[must_use]
    pub fn ray_tracing_available(&self) -> bool {
        self.ray_tracing.is_some()
    }

    /// 汇总底座常驻表、骨架、调试壳以及外部（皮肤层）传入的全部 `SetLayout` 为全局 `SetLayouts`。
    ///
    /// # Errors
    /// 布局重名或句柄为空。
    pub fn build_set_layouts(
        &self,
        ctx: &Context,
        bindless_texture_table: &BindlessTextureTable,
        frame_uniform_table: &FrameUniformTable,
        instance_table: &InstanceTable,
        extra_layouts: &[SetLayout],
    ) -> Result<SetLayouts> {
        let mut list = vec![
            bindless_texture_table.set_layout(),
            frame_uniform_table.set_layout(),
            instance_table.set_layout(),
            self.visibility.occlusion_layout(),
            self.gbuffer.sampled_layout(),
            self.lighting.set_layout(),
            self.transparent.set_layout(),
        ];
        if let Some(stage) = &self.ray_tracing {
            list.extend_from_slice(&stage.layouts());
        }
        list.extend_from_slice(extra_layouts);
        list.extend_from_slice(&self.post.layouts());
        list.extend_from_slice(&self.debug_draw.layouts());
        let set_layouts = SetLayouts::new(list)?;
        set_layouts.name_all(ctx);
        Ok(set_layouts)
    }

    /// 阶段 B：接入全局 `SetLayouts` 装配骨架核心（6 包）与末段调试壳（2 包）。
    ///
    /// # Errors
    /// 任一阶段 B 管线创建失败。
    pub fn finish(
        self,
        ctx: &Context,
        set_layouts: &SetLayouts,
        shaders: &ShaderLibrary,
    ) -> Result<CoreRenderPacks> {
        let ray_tracing = self
            .ray_tracing
            .map(|stage| stage.finish(ctx, set_layouts, shaders))
            .transpose()?;
        let visibility = self.visibility.finish(ctx, set_layouts, shaders)?;
        let gbuffer = self.gbuffer.finish(ctx, set_layouts, shaders)?;
        let lighting = self.lighting.finish(ctx, set_layouts, shaders)?;
        let transparent = self.transparent.finish(ctx, set_layouts, shaders)?;
        let post = self.post.finish(ctx, set_layouts, shaders)?;
        let debug_draw = self.debug_draw.finish(ctx, set_layouts, shaders)?;
        let overlay = OverlayGpu::new(ctx, set_layouts, shaders)?;

        Ok(CoreRenderPacks {
            ray_tracing,
            visibility,
            gbuffer,
            lighting,
            transparent,
            post,
            debug_draw,
            overlay,
        })
    }
}

impl CoreRenderPacks {

    /// 当前设备是否支持并已就绪硬件光线求交公共底座。
    #[must_use]
    pub fn ray_tracing_available(&self) -> bool {
        self.ray_tracing.is_some()
    }

    /// 将全部直管核心 GPU 包逐一插入 World（保留各模块与面板的独立只读资源查询能力），
    /// 返回已插入的包名清单供启动日志汇报。
    pub fn insert_all(self, commands: &mut Commands) -> Vec<&'static str> {
        let mut names = Vec::with_capacity(CORE_PACK_MANIFEST.len());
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
        push_pack!(self.post);
        push_pack!(self.debug_draw);
        push_pack!(self.overlay);
        names
    }

    /// 按严格反序（末段调试壳 → 骨架核心）从 World 移除全部直管核心 GPU 包。
    /// 调用方须先完成 `device_wait_idle`，并已移除 `RenderFeatureHost` 与 `SetLayouts`，在之后拆除 `FramePool` / `Swapchain` / 常驻池 / `Context`。
    pub fn remove_all(world: &mut World) {
        // 末段 · 调试工具壳
        world.remove_resource::<OverlayGpu>();
        world.remove_resource::<DebugDrawGpu>();
        // 层 1 · 骨架核心
        world.remove_resource::<PostGpu>();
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
    pub post: &'a mut PostGpu,
    pub debug_draw: &'a mut DebugDrawGpu,
    pub overlay: &'a mut OverlayGpu,
}

impl CoreRenderPacksBorrow<'_> {
    /// 按确定顺序（骨架核心 → 末段调试工具壳）逐一访问全部在场直管核心 GPU 包。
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
        assert_eq!(CORE_PACK_MANIFEST.len(), 8);
        let unique: HashSet<&str> = CORE_PACK_MANIFEST.iter().map(|(n, _)| *n).collect();
        assert_eq!(unique.len(), 8, "核心包名不得重复");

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
