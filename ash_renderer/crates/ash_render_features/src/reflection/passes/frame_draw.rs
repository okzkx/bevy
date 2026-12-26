//! 一帧的反射录制束：拷贝 → 步进/解析 → 合成，三步按固定顺序录在同一段里。
//!
//! 关档或非 Lambert 视图时本束为 `None`，`record_frame` 连屏障都不录，与不开反射逐字节一致。

use ash::{vk, Device};

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::device::barrier::ImageBarrier;
use ash_render_core::core::record::fullscreen::{record_fullscreen_sampled, FullscreenPass};
use ash_render_core::core::record::graphics::PipelineRef;

use super::ssr_draw::SsrFrameDraw;

/// 反射三段（拷贝 / 步进与解析 / 合成）的录制束：句柄与图像均为本帧槽所有。
pub struct ReflectionFrameDraw {
    pub(crate) march: SsrFrameDraw,
    pub(crate) hdr_image: vk::Image,
    pub(crate) hdr_view: vk::ImageView,
    pub(crate) copy_image: vk::Image,
    pub(crate) copy_view: vk::ImageView,
    pub(crate) extent: vk::Extent2D,
    pub(crate) copy_pipeline: PipelineRef,
    pub(crate) composite_pipeline: PipelineRef,
    pub(crate) copy_set: DescSet,
    pub(crate) composite_sets: [DescSet; 6],
    /// 合成端与步进端共享的粗糙度截断阈值。
    pub(crate) roughness_cutoff: f32,
}

impl ReflectionFrameDraw {
    /// 录制 ⑥ 屏幕空间反射整段（HDR 拷贝 + 步进/解析 compute + 反射全屏合成）。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            // 合成写 HDR → 只读：拷贝 pass 与步进 compute 均采样它
            ImageBarrier::color_to_sampled(self.hdr_image).record(device, cb);
            record_fullscreen_sampled(
                device,
                cb,
                self.copy_image,
                // 等上轮片元采样读完再覆写（本帧槽 WAR）
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                &FullscreenPass {
                    view: self.copy_view,
                    extent: self.extent,
                    clear: None,
                    pipeline: self.copy_pipeline,
                    sets: std::slice::from_ref(&self.copy_set),
                },
            );
            // 半分辨率步进 + 时域解析
            self.march.record(device, cb);
            // HDR 丢弃旧内容转回附件（基色读自 hdr_copy），反射合成覆盖写入
            ImageBarrier::discard_to_color(
                self.hdr_image,
                vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::COMPUTE_SHADER,
            )
            .record(device, cb);
            FullscreenPass {
                view: self.hdr_view,
                extent: self.extent,
                clear: None,
                pipeline: self.composite_pipeline,
                sets: &self.composite_sets,
            }
            .record_with_push(
                device,
                cb,
                vk::ShaderStageFlags::FRAGMENT,
                &self.roughness_cutoff.to_ne_bytes(),
            );
        }
    }
}
