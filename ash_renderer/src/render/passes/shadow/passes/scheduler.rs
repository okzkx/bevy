//! 阴影帧级录制束与按需布局迁移调度：只对脏级联或未初始化级联录屏障与深度写入，
//! 静态/跳过帧直接保持 `SHADER_READ_ONLY_OPTIMAL`（零写入、零跨帧 WAR 阻塞）。

use ash::{vk, Device};

use crate::render::core::binding::set_layout::DescSet;
use crate::render::core::device::barrier::ImageBarrier;
use crate::render::stats::perf_ledger::{FrameMark, TimestampPoint};

use super::super::config::SHADOW_CASCADES;
use super::cull_build::ShadowBuildDraw;
use super::depth_pass::ShadowWriteDraw;

/// 一帧 shadow 的录制输入束。
pub struct ShadowFrameDraw {
    /// 命令组装 + depth pass（关闭/空场/全静态跳过为 None）。
    pub passes: Option<ShadowPasses>,
    /// shadow 描述符集（合成 pass 恒绑）。
    pub set: DescSet,
    /// 四张级联深度图句柄。
    pub images: [vk::Image; SHADOW_CASCADES],
    /// 首次需要从 `UNDEFINED` 转入 `SHADER_READ_ONLY_OPTIMAL` 的级联掩码。
    pub init_mask: u8,
}

/// 同门的两段：② 命令组装 dispatch 与 ③ 逐级联 depth 绘制。
pub struct ShadowPasses {
    pub build: ShadowBuildDraw,
    pub write: ShadowWriteDraw,
}

impl ShadowFrameDraw {
    /// ② 段：shadow 命令组装（跳过时不录）。
    pub fn record_build(&self, device: &Device, cb: vk::CommandBuffer, instance_set: DescSet) {
        if let Some(passes) = &self.passes {
            passes.build.record(device, cb, instance_set, self.set);
        }
    }

    /// ③ 段：仅对脏级联与未初始化级联执行布局迁移与绘制；干净缓存级联零屏障零阻塞。
    pub(crate) fn record_depth(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        mark: &FrameMark<'_>,
    ) {
        let dirty_mask = self.passes.as_ref().map_or(0u8, |p| p.write.dirty_mask);
        let transition_mask = dirty_mask | self.init_mask;
        unsafe {
            // 进场：只迁移本帧要写入或首次初始化的级联；src_stage 仅等片元采样（GI 已切 RT）。
            for (c, &image) in self.images.iter().enumerate() {
                if (transition_mask & (1u8 << c)) == 0 {
                    continue;
                }
                let src_stage = if (self.init_mask & (1u8 << c)) != 0 {
                    vk::PipelineStageFlags::TOP_OF_PIPE
                } else {
                    vk::PipelineStageFlags::FRAGMENT_SHADER
                };
                ImageBarrier::discard_to_depth_attachment(image, src_stage).record(device, cb);
            }
            if let Some(passes) = &self.passes {
                passes.write.record(device, cb, self.set, mark);
            } else {
                mark.mark(TimestampPoint::ShadowC0);
                mark.mark(TimestampPoint::ShadowC1);
                mark.mark(TimestampPoint::ShadowC2);
            }
            // 出场：仅把本帧迁移进深度附件的级联转回 SHADER_READ_ONLY。
            for (c, &image) in self.images.iter().enumerate() {
                if (transition_mask & (1u8 << c)) != 0 {
                    ImageBarrier::depth_attachment_to_sampled(image).record(device, cb);
                }
            }
        }
    }
}
