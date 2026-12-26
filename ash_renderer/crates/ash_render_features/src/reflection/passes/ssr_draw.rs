//! 屏幕空间反射步进 + 时域解析录制束（两条半分辨率 compute 管线，零堆分配屏障）。
//!
//! 集序固定为「帧 UBO → G-buffer 采样集 → 反射 march/resolve 集」；参数面走 128 B push
//! （尺寸 + 步数 + 距离/厚度/门控/强度 + `prev_view_proj` + `jitter` + `temporal_weight`）。

use ash::{vk, Device};

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff};

use super::super::resources::SSR_PUSH_BYTES;

/// 单层彩色图像子资源范围。
fn color_subresource() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .base_mip_level(0)
        .level_count(1)
        .base_array_layer(0)
        .layer_count(1)
}

/// 一帧的步进 + 解析录制束（全部字段固定栈布局，录制期零堆分配）。
pub(crate) struct SsrFrameDraw {
    pub(crate) march: ComputeHandles,
    pub(crate) resolve: ComputeHandles,
    pub(crate) frame_set: DescSet,
    pub(crate) gbuffer_set: DescSet,
    pub(crate) march_set: DescSet,
    pub(crate) resolve_set: DescSet,
    pub(crate) half: vk::Extent2D,
    pub(crate) push: [u8; SSR_PUSH_BYTES],
    /// 历史图句柄 `[读颜色, 读视距, 写颜色, 写视距]`；录制前排跨帧内存序。
    pub(crate) history: [vk::Image; 4],
    /// 本帧工作图 `[原始反射图, 命中面键]`：步进前排 WAR。
    pub(crate) work: [vk::Image; 2],
}

impl SsrFrameDraw {
    /// 录步进 + 时域解析两段 dispatch（固定栈数组屏障，零堆分配，无冗余屏障）。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        let range = color_subresource();
        // 历史图在帧间保持 GENERAL 布局，只换访问角色：读源等上帧写（RAW），写目标等上帧采样读（WAR）。
        let history_barriers: [vk::ImageMemoryBarrier; 4] = std::array::from_fn(|i| {
            let (src, dst) = if i < 2 {
                (vk::AccessFlags::SHADER_WRITE, vk::AccessFlags::SHADER_READ)
            } else {
                (vk::AccessFlags::SHADER_READ, vk::AccessFlags::SHADER_WRITE)
            };
            vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(self.history[i])
                .subresource_range(range)
                .src_access_mask(src)
                .dst_access_mask(dst)
        });
        unsafe {
            device.cmd_pipeline_barrier(
                cb,
                // 历史颜色图上一帧被合成片段着色器采样过，源阶段须同时等片元与 compute。
                vk::PipelineStageFlags::COMPUTE_SHADER | vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &history_barriers,
            );
        }

        // 工作图 WAR：上一帧解析读过 `[half, key]`，本帧步进覆写前需排 COMPUTE→COMPUTE 读后写。
        let work_war: [vk::ImageMemoryBarrier; 2] = std::array::from_fn(|i| {
            vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(self.work[i])
                .subresource_range(range)
                .src_access_mask(vk::AccessFlags::SHADER_READ)
                .dst_access_mask(vk::AccessFlags::SHADER_WRITE)
        });
        unsafe {
            device.cmd_pipeline_barrier(
                cb,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &work_war,
            );
        }

        // 步进写 → 解析读：Handoff::ComputeRead 全局内存屏障已完整覆盖 GENERAL 布局工作图 RAW，无需二次屏障。
        let groups = groups_of(self.half);
        unsafe {
            self.march.record_grid(
                device,
                cb,
                &[self.frame_set, self.gbuffer_set, self.march_set],
                &self.push,
                groups,
                Handoff::ComputeRead,
            );
            self.resolve.record_grid(
                device,
                cb,
                &[self.frame_set, self.gbuffer_set, self.resolve_set],
                &self.push,
                groups,
                Handoff::ComputeFragmentRead,
            );
        }
    }
}

/// 8×8 workgroup 覆盖给定 extent 需要的 dispatch 组数（至少 1 组）。
fn groups_of(extent: vk::Extent2D) -> (u32, u32) {
    (
        extent.width.div_ceil(8).max(1),
        extent.height.div_ceil(8).max(1),
    )
}
