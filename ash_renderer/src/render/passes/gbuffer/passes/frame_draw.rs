//! ④ G-buffer 录制束：收拢进场五图屏障、不透明几何动态渲染（4 MRT + reverse-Z 深度 +
//! indirect draw）与出场转只读屏障，消除 `record_frame.rs` 对四张 MRT 附件的重复罗列。

use ash::{vk, Device};

use crate::common::error::Result;
use crate::render::core::binding::set_layout::DescSet;
use crate::render::core::device::barrier::ImageBarrier;
use crate::render::core::device::buffer::BufferHandle;
use crate::render::core::record::graphics::{
    bind_graphics, bind_vertex_index, color_attachment, full_rect, reverse_z_depth_attachment,
    set_viewport_scissor, PipelineRef,
};
use crate::render::resident::tables::instance_table::INDIRECT_COMMAND_SIZE;
use crate::render::stats::perf_ledger::{FrameMark, TimestampPoint};

use super::super::resources::GBufferTargets;

/// indirect draw 的命令步长（`VkDrawIndexedIndirectCommand` 20B，与命令环同一常量）。
const INDIRECT_COMMAND_STRIDE: u32 = INDIRECT_COMMAND_SIZE as u32;

/// 四张 G-buffer 颜色附件清屏色（与 `[albedo, normal, matparam, emissive]` 一一对应）。
const GBUFFER_CLEAR_COLORS: [[f32; 4]; 4] = [
    [0.0, 0.0, 0.0, 0.0], // albedo
    [0.0, 0.0, 0.0, 0.0], // normal
    [0.0, 0.0, 0.0, 1.0], // matparam（reflectance 占位 1.0）
    [0.0, 0.0, 0.0, 0.0], // emissive
];

/// ④ G-buffer 段录制输入束。
pub struct GBufferFrameDraw<'a> {
    pub pipeline: PipelineRef,
    pub bindless_set: DescSet,
    pub frame_set: DescSet,
    pub instance_set: DescSet,
    /// 非空场时必须提供 `(vertex_buffer, index_buffer)`（空场可为 `None`）。
    pub pool_buffers: Option<(BufferHandle, BufferHandle)>,
    pub indirect_count: u32,
    pub indirect_buffer: BufferHandle,
    pub targets: &'a GBufferTargets,
    pub depth_image: vk::Image,
    pub depth_view: vk::ImageView,
    pub extent: vk::Extent2D,
    pub slot: usize,
}

impl GBufferFrameDraw<'_> {
    /// ① 进场屏障：将本槽 4 张 G-buffer 附件与 HDR 目标从 `UNDEFINED` 转入 `COLOR_ATTACHMENT_OPTIMAL`。
    ///
    /// # Safety
    /// `cb` 须处于录制态，且本槽上一轮 GPU 使用已被 fence 等完。
    pub(crate) unsafe fn record_entry_barriers(
        device: &Device,
        cb: vk::CommandBuffer,
        targets: &GBufferTargets,
        slot: usize,
    ) {
        for image in targets.entry_images(slot) {
            unsafe {
                ImageBarrier::discard_to_color(image, vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                    .record(device, cb);
            }
        }
    }

    /// 录制 ④ G-buffer 动态渲染 + indirect draw → `TimestampPoint::GBuffer` → 出场转只读屏障
    ///（4 MRT → `SHADER_READ_ONLY_OPTIMAL`，深度 → `DEPTH_STENCIL_READ_ONLY_OPTIMAL`）。
    ///
    /// # Safety
    /// `cb` 须处于录制态，所有句柄与描述符集在提交完成前须保持有效。
    pub(crate) unsafe fn record(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        mark: &FrameMark<'_>,
    ) -> Result<()> {
        let views = self.targets.gbuffer_views(self.slot);
        let color_attachments = [
            color_attachment(views[0], Some(GBUFFER_CLEAR_COLORS[0])),
            color_attachment(views[1], Some(GBUFFER_CLEAR_COLORS[1])),
            color_attachment(views[2], Some(GBUFFER_CLEAR_COLORS[2])),
            color_attachment(views[3], Some(GBUFFER_CLEAR_COLORS[3])),
        ];
        let depth_attachment = reverse_z_depth_attachment(self.depth_view);

        unsafe {
            device.cmd_begin_rendering(
                cb,
                &vk::RenderingInfo::default()
                    .render_area(full_rect(self.extent))
                    .layer_count(1)
                    .color_attachments(&color_attachments)
                    .depth_attachment(&depth_attachment),
            );

            if self.indirect_count > 0
                && let Some((vertex_buffer, index_buffer)) = self.pool_buffers
            {
                bind_graphics(
                    device,
                    cb,
                    &self.pipeline,
                    &[self.bindless_set, self.frame_set, self.instance_set],
                );
                // 坑：viewport 正高度，Y 已在 shader 中翻转。
                set_viewport_scissor(device, cb, self.extent);
                bind_vertex_index(device, cb, vertex_buffer.raw(), index_buffer.raw());
                device.cmd_draw_indexed_indirect(
                    cb,
                    self.indirect_buffer.raw(),
                    0,
                    self.indirect_count,
                    INDIRECT_COMMAND_STRIDE,
                );
            }

            device.cmd_end_rendering(cb);
            mark.mark(TimestampPoint::GBuffer);

            // G-buffer 四色附件 → SHADER_READ_ONLY，深度 → DEPTH_READ_ONLY，供 GI/SSAO/合成/Hi-Z 采样。
            for image in self.targets.gbuffer_images(self.slot) {
                ImageBarrier {
                    dst_stage: vk::PipelineStageFlags::FRAGMENT_SHADER
                        | vk::PipelineStageFlags::COMPUTE_SHADER,
                    ..ImageBarrier::color_to_sampled(image)
                }
                .record(device, cb);
            }
            ImageBarrier::depth_attachment_to_read_only(self.depth_image).record(device, cb);
        }
        Ok(())
    }
}
