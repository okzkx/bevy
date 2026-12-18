//! overlay 调试 UI 渲染底层自治 GPU 包（[`OverlayGpu`]）：
//! 统一封装 `OverlayPipeline` + `UiVertexRing` + `AtlasGpu`，向上层暴露纯 Rust 字节/数组接口，
//! 使 `overlay/` 模块完全与 `ash::vk` 解耦。

use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::SetLayouts;
use crate::render::core::binding::shader_library::ShaderLibrary;
use crate::render::core::device::buffer::BufferHandle;
use crate::render::core::device::context::Context;
use crate::render::core::device::transfer::{Ticket, Uploader};
use crate::render::core::pipeline::pipeline_reloader::PipelineReloader;
use crate::render::core::pipeline::render_pack_lifecycle::{RenderPackLifecycle, RenderPackTier};
use crate::render::core::record::graphics::PipelineRef;
use crate::render::resident::tables::bindless_texture_table::{BindlessTextureTable, SlotBinding};

use super::passes::{OverlayPipeline, OVERLAY_PIPELINE};
use super::resources::{AtlasGpu, UiVertex, UiVertexRing};

/// overlay 调试 UI 的唯一 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆管线，再拆动态顶点/索引环，最后拆图集及 graveyard。
#[derive(Resource)]
pub struct OverlayGpu {
    pipeline: OverlayPipeline,
    ring: UiVertexRing,
    atlas: AtlasGpu,
}

impl RenderPackLifecycle for OverlayGpu {
    fn pack_name(&self) -> &'static str {
        "OverlayGpu"
    }

    fn tier(&self) -> RenderPackTier {
        RenderPackTier::DebugShell
    }

    fn reload_pipelines_idle(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        r.custom(
            &mut self.pipeline,
            &OVERLAY_PIPELINE,
            OverlayPipeline::new,
        )?;
        Ok(())
    }
}

impl OverlayGpu {
    /// 一次性构建 overlay 管线、动态顶点环与空图集账面。
    ///
    /// # Errors
    /// 顶点/索引环或图形管线创建失败。
    pub fn new(ctx: &Context, set_layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        let ring = UiVertexRing::new(ctx)?;
        let pipeline = OverlayPipeline::new(ctx, set_layouts, shaders)?;
        Ok(Self {
            pipeline,
            ring,
            atlas: AtlasGpu::default(),
        })
    }

    /// 整传并安装新一代字体图集（纯字节 + 尺寸接口，不向调用方暴露 `ash::vk`）。
    pub(crate) fn upload_font_atlas(
        &mut self,
        ctx: &Context,
        tables: &mut BindlessTextureTable,
        uploader: &mut Uploader,
        rgba8: &[u8],
        extent: [u32; 2],
        generation: u64,
    ) -> Result<(Ticket, SlotBinding)> {
        self.atlas
            .upload_font_atlas(ctx, tables, uploader, rgba8, extent, generation)
    }

    /// 整传并安装一张用户贴图（`egui::TextureId::Managed(id)`）。
    pub(crate) fn upload_user_texture(
        &mut self,
        ctx: &Context,
        tables: &mut BindlessTextureTable,
        uploader: &mut Uploader,
        id: u64,
        rgba8: &[u8],
        extent: [u32; 2],
    ) -> Result<(Ticket, SlotBinding)> {
        self.atlas
            .upload_user_texture(ctx, tables, uploader, id, rgba8, extent)
    }

    /// 释放指定用户贴图（幂等；旧资源进 graveyard 等双条件排空）。
    pub fn free_user_texture(&mut self, tables: &mut BindlessTextureTable, id: u64) {
        self.atlas.free_user(tables, id);
    }

    /// 排空图集/用户贴图 graveyard（双条件：在飞图形帧 + 上传票据）。
    pub fn drain_graveyard(
        &mut self,
        uploader: &Uploader,
        wait_draws: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        self.atlas.drain_graveyard(uploader, wait_draws)
    }

    /// 写入本帧槽 UI 顶点与索引流。
    pub(crate) fn write_stream(
        &mut self,
        slot: usize,
        vertices: &[UiVertex],
        indices: &[u32],
    ) -> Result<()> {
        self.ring.write(slot, vertices, indices)
    }

    #[must_use]
    pub fn vertex_capacity(&self) -> usize {
        self.ring.vertex_capacity()
    }

    #[must_use]
    pub fn index_capacity(&self) -> usize {
        self.ring.index_capacity()
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        self.atlas.generation()
    }

    #[must_use]
    pub fn graveyard_len(&self) -> usize {
        self.atlas.graveyard_len()
    }

    #[must_use]
    pub(crate) fn current_slots(&self) -> Option<SlotBinding> {
        self.atlas.current_slots()
    }

    #[must_use]
    pub(crate) fn user_slots(&self, id: u64) -> Option<SlotBinding> {
        self.atlas.user_slots(id)
    }

    /// 取走自上次汇总以来的图集换代与排空统计。
    pub fn take_load_summary(&mut self) -> Option<(u64, [u32; 2], u64, u64)> {
        self.atlas.take_load_summary()
    }

    /// 录制投影（供 `draw_frame` 组装 `UiDraw`）。
    #[must_use]
    pub fn pipeline_rec(&self) -> PipelineRef {
        self.pipeline.rec()
    }

    /// 本帧槽 UI 顶点/索引缓冲句柄（供 `draw_frame` 组装 `UiDraw`）。
    pub fn buffers(&self, slot: usize) -> (BufferHandle, BufferHandle) {
        self.ring.buffers(slot)
    }
}
