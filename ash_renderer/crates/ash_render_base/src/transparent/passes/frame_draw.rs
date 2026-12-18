//! 透明层整帧录制束 [`TransparentFrame`]：收拢 `record_frame.rs` 中原本分散的四段内联录制
//!（① 键/计数 GPU 填充 → ② `collect → sort → gather` → ⑤.5 前向混合渲染 → ⑥ 前深度转回只读）。

use std::slice;

use ash::{vk, Device};

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::device::barrier::{ImageBarrier, MemoryBarrierDesc};
use ash_render_core::core::device::buffer::BufferHandle;
use ash_render_core::core::record::graphics::{
    bind_graphics, bind_vertex_index, full_rect, load_color_attachment, load_depth_attachment,
    set_viewport_scissor, PipelineRef,
};
use ash_render_core::resident::tables::instance_table::INDIRECT_COMMAND_SIZE;

use super::transparent_passes::{
    TransparentCollectDraw, TransparentGatherDraw, TransparentSortPlan,
};

const INDIRECT_COMMAND_STRIDE: u32 = INDIRECT_COMMAND_SIZE as u32;

/// 一帧透明层的录制输入束（零拷贝借用 `TransparentPasses` 的排序表）。
pub struct TransparentFrame<'a> {
    pub transparent_set: DescSet,
    pub collect: TransparentCollectDraw,
    pub sort: TransparentSortPlan<'a>,
    pub gather: TransparentGatherDraw,
    pub pipeline: PipelineRef,
    /// 本帧槽透明间接命令环（20B/条）。
    pub t_commands: BufferHandle,
    /// 本帧槽深度键缓冲（帧首 GPU 填 `-inf`）。
    pub t_keys: BufferHandle,
    /// 本帧槽透明行计数缓冲（`DEVICE_LOCAL`，帧首 GPU 填 `0`）。
    pub t_count: BufferHandle,
    /// 命令条数上界 = 在场行数（非透明行 `instanceCount = 0`）。
    pub command_count: u32,
}

/// ⑤.5 透明前向绘制所需的目标附件、几何缓冲与 6 套描述符集。
pub(crate) struct TransparentForwardTargets {
    pub(crate) extent: vk::Extent2D,
    pub(crate) hdr_view: vk::ImageView,
    pub(crate) depth_image: vk::Image,
    pub(crate) depth_view: vk::ImageView,
    pub(crate) vertex_buffer: BufferHandle,
    pub(crate) index_buffer: BufferHandle,
    pub(crate) sets: [DescSet; 6],
}

impl TransparentFrame<'_> {
    /// ① 帧首预填：在 GPU 侧把 `t_keys` 填 `-inf` 且把 `t_count` 清 `0`，一次屏障交接给 ② compute。
    ///
    /// # Safety
    /// `cb` 须处于录制态，且本槽上一轮使用已被 fence 等完。
    pub(crate) unsafe fn record_prep_fills(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            device.cmd_fill_buffer(
                cb,
                self.t_keys.raw(),
                0,
                vk::WHOLE_SIZE,
                f32::NEG_INFINITY.to_bits(),
            );
            device.cmd_fill_buffer(cb, self.t_count.raw(), 0, vk::WHOLE_SIZE, 0);
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::TRANSFER_WRITE,
                dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER,
                dst_access: vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
            }
            .record(device, cb);
        }
    }

    /// ② compute 段：`collect`（带 RAW+WAW 屏障）→ `sort`（105 趟）→ `gather`（带间接读屏障）。
    pub(crate) fn record_compute(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        instance_set: DescSet,
        cluster_set: DescSet,
    ) {
        self.collect
            .record(device, cb, instance_set, cluster_set, self.transparent_set);
        self.sort.record(device, cb, self.transparent_set);
        self.gather
            .record(device, cb, instance_set, self.transparent_set);
    }

    /// ⑤.5 透明前向混合：合成写 HDR → 透明读写内存屏障 + 深度转附件（合并为单次 barrier），
    /// 随后 LOAD HDR + 只测不写深度执行一次 `cmd_draw_indexed_indirect`。
    ///
    /// # Safety
    /// `cb` 须处于录制态，且深度当前处于 `DEPTH_STENCIL_READ_ONLY_OPTIMAL`、HDR 处于 `COLOR_ATTACHMENT_OPTIMAL`。
    pub(crate) unsafe fn record_forward(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        targets: TransparentForwardTargets,
    ) {
        let TransparentForwardTargets {
            extent,
            hdr_view,
            depth_image,
            depth_view,
            vertex_buffer,
            index_buffer,
            sets,
        } = targets;
        unsafe {
            ImageBarrier::depth_read_only_to_attachment(depth_image).record_with_memory(
                device,
                cb,
                &[MemoryBarrierDesc {
                    src_stage: vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                    src_access: vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                    dst_stage: vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                    dst_access: vk::AccessFlags::COLOR_ATTACHMENT_READ
                        | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                }],
            );
            let color_att = load_color_attachment(hdr_view);
            let depth_att = load_depth_attachment(depth_view);
            device.cmd_begin_rendering(
                cb,
                &vk::RenderingInfo::default()
                    .render_area(full_rect(extent))
                    .layer_count(1)
                    .color_attachments(slice::from_ref(&color_att))
                    .depth_attachment(&depth_att),
            );
            bind_graphics(device, cb, &self.pipeline, &sets);
            set_viewport_scissor(device, cb, extent);
            bind_vertex_index(device, cb, vertex_buffer.raw(), index_buffer.raw());
            device.cmd_draw_indexed_indirect(
                cb,
                self.t_commands.raw(),
                0,
                self.command_count,
                INDIRECT_COMMAND_STRIDE,
            );
            device.cmd_end_rendering(cb);
        }
    }

    /// ⑥ Hi-Z 归约前深度出场：将透明前向重绑过的深度附件转回 `DEPTH_STENCIL_READ_ONLY_OPTIMAL`。
    ///
    /// # Safety
    /// `cb` 须处于录制态，且仅在本帧录制过 [`Self::record_forward`] 时调用。
    pub(crate) unsafe fn record_depth_exit(
        device: &Device,
        cb: vk::CommandBuffer,
        depth_image: vk::Image,
    ) {
        unsafe {
            ImageBarrier {
                src_access: vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
                    | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER
                    | vk::PipelineStageFlags::FRAGMENT_SHADER,
                ..ImageBarrier::depth_attachment_to_read_only(depth_image)
            }
            .record(device, cb);
        }
    }
}
