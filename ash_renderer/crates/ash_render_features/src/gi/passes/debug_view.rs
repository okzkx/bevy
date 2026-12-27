//! patch 调试视图（覆盖图 / 方片 / 体素线框）录制束，画在 ⑨ 后处理 `AfterPostLdr`（SMAA 前 LDR 目标）上。

use ash::{vk, Device};

use ash_common::bytes::{put_f32, put_u32s};
use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::device::barrier::ImageBarrier;
use ash_render_core::core::record::graphics::{
    bind_graphics, color_attachment, full_rect, load_color_attachment, set_viewport_scissor,
    PipelineRef,
};

use crate::gi::resources::{GI_VIEW_PUSH_SIZE, VOXEL_WIRE_PUSH_SIZE};

/// ⑨ 后处理 `AfterPostLdr` patch 调试视图的录制输入。
#[derive(Clone, Copy)]
pub struct GiViewDraw {
    pub cover: Option<PipelineRef>,
    pub marker: Option<PipelineRef>,
    pub wire: Option<PipelineRef>,
    pub wire_push: [u8; VOXEL_WIRE_PUSH_SIZE as usize],
    pub wire_edges: u32,
    pub push: [u8; GI_VIEW_PUSH_SIZE as usize],
    pub frame_set: DescSet,
    pub gbuffer_set: DescSet,
    pub gi_set: DescSet,
    pub scgi_set: DescSet,
    pub capacity: u32,
    pub ldr_view: vk::ImageView,
    pub ldr_image: vk::Image,
    pub extent: vk::Extent2D,
}

impl GiViewDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            ImageBarrier::transition(
                self.ldr_image,
                vk::ImageAspectFlags::COLOR,
                (
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                ),
                (
                    vk::PipelineStageFlags::FRAGMENT_SHADER,
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                ),
                (
                    vk::AccessFlags::SHADER_READ,
                    vk::AccessFlags::COLOR_ATTACHMENT_READ
                        | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                ),
            )
            .record(device, cb);

            let cover_sets = [self.frame_set, self.gbuffer_set, self.gi_set, self.scgi_set];
            let marker_sets = [self.frame_set, self.gbuffer_set, self.gi_set];
            if let Some(cover) = &self.cover {
                let attachment = color_attachment(self.ldr_view, None);
                device.cmd_begin_rendering(
                    cb,
                    &vk::RenderingInfo::default()
                        .render_area(full_rect(self.extent))
                        .layer_count(1)
                        .color_attachments(std::slice::from_ref(&attachment)),
                );
                bind_graphics(device, cb, cover, &cover_sets);
                set_viewport_scissor(device, cb, self.extent);
                device.cmd_push_constants(
                    cb,
                    cover.layout,
                    vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                    0,
                    &self.push,
                );
                device.cmd_draw(cb, 3, 1, 0, 1);
                device.cmd_end_rendering(cb);
            }
            if let Some(marker) = &self.marker {
                let attachment = load_color_attachment(self.ldr_view);
                device.cmd_begin_rendering(
                    cb,
                    &vk::RenderingInfo::default()
                        .render_area(full_rect(self.extent))
                        .layer_count(1)
                        .color_attachments(std::slice::from_ref(&attachment)),
                );
                bind_graphics(device, cb, marker, &marker_sets);
                set_viewport_scissor(device, cb, self.extent);
                device.cmd_push_constants(
                    cb,
                    marker.layout,
                    vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                    0,
                    &self.push,
                );
                device.cmd_draw(cb, 6, self.capacity, 0, 0);
                device.cmd_end_rendering(cb);
            }
            if let Some(wire) = &self.wire {
                let attachment = load_color_attachment(self.ldr_view);
                device.cmd_begin_rendering(
                    cb,
                    &vk::RenderingInfo::default()
                        .render_area(full_rect(self.extent))
                        .layer_count(1)
                        .color_attachments(std::slice::from_ref(&attachment)),
                );
                bind_graphics(device, cb, wire, &marker_sets);
                set_viewport_scissor(device, cb, self.extent);
                device.cmd_push_constants(
                    cb,
                    wire.layout,
                    vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                    0,
                    &self.wire_push,
                );
                device.cmd_draw(cb, 2, self.wire_edges, 0, 0);
                device.cmd_end_rendering(cb);
            }
            ImageBarrier::color_to_sampled(self.ldr_image).record(device, cb);
        }
    }
}

#[must_use]
pub fn pack_view_push(
    view: u32,
    normal_source: u32,
    extent: vk::Extent2D,
    irradiance_source: u32,
) -> [u8; GI_VIEW_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_VIEW_PUSH_SIZE as usize];
    put_u32s(
        &mut push,
        0,
        &[
            view,
            normal_source,
            extent.width,
            extent.height,
            irradiance_source,
        ],
    );
    push
}

#[must_use]
pub fn pack_voxel_wire_push(
    view: u32,
    options: u32,
    extent: vk::Extent2D,
    shrink: f32,
) -> [u8; VOXEL_WIRE_PUSH_SIZE as usize] {
    let mut push = [0u8; VOXEL_WIRE_PUSH_SIZE as usize];
    put_u32s(&mut push, 0, &[view, options, extent.width, extent.height]);
    put_f32(&mut push, 16, shrink);
    push
}

/// `build_view_draw` 输入束。
pub(crate) struct ViewDrawCtx<'a> {
    pub(crate) settings: &'a crate::gi::config::GiSettings,
    pub(crate) config: &'a crate::gi::config::SurfaceCacheConfig,
    pub(crate) pipelines: &'a crate::gi::resources::GiPipelines,
    pub(crate) extent: vk::Extent2D,
    pub(crate) irradiance_source: u32,
    pub(crate) frame_set: DescSet,
    pub(crate) gbuffer_set: DescSet,
    pub(crate) gi_set: DescSet,
    pub(crate) scgi_set: DescSet,
    pub(crate) ldr: (vk::ImageView, vk::Image, vk::Extent2D),
}

/// 按当前设置与管线组装 `AfterPostLdr` GI 调试视图录制束（全关时返回 `None`）。
#[must_use]
pub(crate) fn build_view_draw(ctx: ViewDrawCtx<'_>) -> Option<GiViewDraw> {
    let cover = ctx.settings.cover_enabled().then(|| ctx.pipelines.cover());
    let marker = ctx.settings.markers_enabled().then(|| ctx.pipelines.marker());
    let wire = ctx.settings.voxel_wire_enabled().then(|| ctx.pipelines.wire());
    if cover.is_none() && marker.is_none() && wire.is_none() {
        return None;
    }
    let res = ctx.config.res;
    let wire_edges = ctx
        .config
        .cascades
        .saturating_mul(res)
        .saturating_mul(res)
        .saturating_mul(res)
        .saturating_mul(3);
    let wire_options = u32::from(ctx.settings.voxel_wire_finest_only) << 1;
    Some(GiViewDraw {
        cover,
        marker,
        wire,
        wire_push: pack_voxel_wire_push(
            ctx.settings.view,
            wire_options,
            ctx.extent,
            ctx.settings.voxel_wire_shrink,
        ),
        wire_edges,
        push: pack_view_push(
            ctx.settings.view,
            ctx.settings.normal_source,
            ctx.extent,
            ctx.irradiance_source,
        ),
        frame_set: ctx.frame_set,
        gbuffer_set: ctx.gbuffer_set,
        gi_set: ctx.gi_set,
        scgi_set: ctx.scgi_set,
        capacity: ctx.config.capacity,
        ldr_view: ctx.ldr.0,
        ldr_image: ctx.ldr.1,
        extent: ctx.ldr.2,
    })
}
