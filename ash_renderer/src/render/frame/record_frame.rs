//! 整帧录制：`FramePool::record_frame` 按九段固定顺序录完所有 pass 并提交。功能输入在
//! [`RenderFeatures`](super::render_features::RenderFeatures)，场景资源在
//! [`SceneResources`](super::scene_resources::SceneResources)，本模块只管录制编排。
//!
//! 全程用 Vulkan 1.3 动态渲染（无 RenderPass/Framebuffer，`loadOp=CLEAR` 即清屏）。每帧布局：
//! - 颜色：acquire 后内容不要 → UNDEFINED→COLOR_ATTACHMENT_OPTIMAL 进场，画完 → PRESENT_SRC_KHR；
//! - 深度：每帧 UNDEFINED 进场（旧内容丢弃，配 loadOp CLEAR）；storeOp STORE 是因为本帧
//!   合成与 Hi-Z 归约还要采样它，采完即弃，不跨帧保留（跨帧的是 Hi-Z 金字塔），也就没有出场屏障。

use std::slice;

use super::frame_pool::{FramePool, UploadWait};
use super::render_features::RenderFeatures;
use super::scene_resources::SceneResources;

use ash::vk;

use crate::common::error::Result;
use crate::render::core::device::barrier::ImageBarrier;
use crate::render::core::record::fullscreen::FullscreenPass;
use crate::render::passes::gbuffer::GBufferFrameDraw;
use crate::render::passes::transparent::TransparentFrame;
use crate::render::stats::gpu_timer::{FrameMark, TimestampPoint};
use crate::render::core::device::swapchain::PresentTarget;

/// 固定长度栈数组收拢提交等待项（`image_available` + 可选上传 timeline 票据，热路径零堆分配）。
fn collect_submit_waits(
    image_available: vk::Semaphore,
    upload_wait: UploadWait,
) -> (
    [vk::Semaphore; 2],
    [vk::PipelineStageFlags; 2],
    [u64; 2],
    usize,
) {
    let mut semaphores = [image_available, vk::Semaphore::null()];
    let mut stages = [
        vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
        vk::PipelineStageFlags::empty(),
    ];
    let mut values = [0u64, 0u64];
    let count = if let Some(upload) = upload_wait.entry() {
        semaphores[1] = upload.semaphore;
        stages[1] = upload.dst_stage;
        values[1] = upload.value;
        2
    } else {
        1
    };
    (semaphores, stages, values, count)
}

impl FramePool {
    /// 录制并提交一帧：进场合批屏障（颜色+深度+G-buffer+HDR）→ compute 段 → shadow depth →
    /// G-buffer → 表面缓存 GI / SSAO / 屏幕阴影 → 合成 + SSR + 透明前向 → Hi-Z 归约 →
    /// Bloom → tonemap → SMAA → neighborhood + UI → 出场屏障 → queue_submit。
    ///
    /// # Errors
    /// 录制、资源句柄缺失、fence 重置或 `queue_submit` 失败（调用方须按致命错误冒泡）。
    pub fn record_frame(
        &self,
        target: &PresentTarget,
        feature: &mut RenderFeatures<'_>,
        res: &SceneResources<'_>,
    ) -> Result<()> {
        // # Safety: 前提由帧循环在调用前建立（draw_frame 先 wait_for_slot 再 acquire_index）
        unsafe { self.record_frame_steps(target, feature, res) }
    }

    /// 录制体九段，顺序固定：
    /// ① 进场（计时 + 7 图合批进场屏障 + 透明排序键预填）
    /// ② compute 前置
    /// ③ shadow depth
    /// ④ G-buffer（含 5 图合批出场屏障）
    /// ④.5 表面缓存 GI / ④.6 SSAO / ④.65 屏幕阴影遮罩
    /// ⑤ 合成 + SSR + 透明前向
    /// ⑥ Hi-Z 归约
    /// ⑦⑧ 后处理链（Bloom/tonemap/SMAA/neighborhood + UI，通过 `record_neighborhood_with` 自动闭环）
    /// ⑨ 出场 + 零堆分配提交。
    ///
    /// # Safety
    /// 本槽 fence 已由 `wait_for_slot` 等完（cb 与槽私有附件无 GPU 在用）；`target` 四件套
    /// 属于同一次 `acquire_index` 的 image index，且 acquire 用的是本槽 `image_available`；
    /// `feature` 与 `res` 内句柄均按当前 slot 取且录制期间存活。
    unsafe fn record_frame_steps(
        &self,
        target: &PresentTarget,
        feature: &mut RenderFeatures<'_>,
        res: &SceneResources<'_>,
    ) -> Result<()> {
        let frame = &self.frames[self.current];
        let device = &self.device;
        let slot = self.current;
        let cb = frame.command_buffer;
        let extent = target.extent;
        let mark = FrameMark {
            cb,
            slot,
            timer: feature.timer,
        };

        // ---- ① 进场：cb 开始 → 帧计时 → 7 张独立附件合批进场屏障 → 透明排序键预填 ----
        // # Safety: 本槽 fence 已等完且命令缓冲已重置，单次提交合法。
        unsafe {
            device.begin_command_buffer(
                cb,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
        }

        if let Some(timer) = feature.timer {
            timer.reset_and_start(cb, slot);
        }

        // 7 张彼此独立的图像（swapchain 颜色 + 本槽深度 + G-buffer 4 附件 + HDR 目标）一次合批迁移：
        // swapchain 颜色依赖 acquire（COLOR_ATTACHMENT_OUTPUT），深度/G-buffer/HDR 上轮已被 fence 排空。
        let gbuffer_entries = GBufferFrameDraw::entry_barriers(res.gbuffer, slot);
        let entry_barriers = [
            ImageBarrier::discard_to_color(
                target.image,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            ),
            ImageBarrier::discard_to_depth_attachment(
                frame.depth.image,
                vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                    | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
            ),
            gbuffer_entries[0],
            gbuffer_entries[1],
            gbuffer_entries[2],
            gbuffer_entries[3],
            gbuffer_entries[4],
        ];
        // # Safety: cb 处于录制态，7 张独立图像均在本帧槽/acquire 存活期内。
        unsafe { ImageBarrier::record_batch(device, cb, &entry_barriers) };

        if let Some(t) = feature.transparent.as_ref() {
            // # Safety: cb 处于录制态，透明层排序键与计数缓冲按本槽存活。
            unsafe { t.record_prep_fills(device, cb) };
        }

        // ---- ② compute 前置：IBL 烘焙 → 求交器 → 剔除 → 遮挡 → LOD → indirect → shadow → cluster → 透明 ----
        feature.ibl.record_bake(device, cb, slot);
        mark.mark(TimestampPoint::IblCapture);

        if let Some(ray_tracing) = feature.ray_tracing.as_mut() {
            ray_tracing.record_tlas(device, cb, res.instance_set, slot);
        }
        mark.mark(TimestampPoint::RayTracingTlas);
        if let Some(ray_tracing) = feature.ray_tracing.as_mut() {
            ray_tracing.record_debug(device, cb, res.instance_set, res.frame_set);
        }
        mark.mark(TimestampPoint::RayTracingRays);

        // # Safety: 以下可见性、阴影构建、分簇与透明 compute 均消费本槽存活的管线与缓冲句柄。
        unsafe {
            if let Some(frustum_cull) = &feature.frustum_cull {
                frustum_cull.record(device, cb, res.instance_set);
            } else {
                feature.visibility_ring_ops.record_fill_marks(device, cb);
            }

            if feature.hiz.occlusion.is_some() {
                feature.hiz.record_occlusion(device, cb, res.instance_set);
            } else {
                feature.visibility_ring_ops.record_fill_occ(device, cb);
            }

            feature.visibility_ring_ops.record_lod_prep(device, cb);
            if let Some(lod) = &feature.lod {
                lod.record(device, cb, res.instance_set);
            }

            feature.visibility_ring_ops.record_diag_copy(device, cb);

            if let Some(indirect) = &feature.indirect {
                indirect.record(device, cb, res.instance_set);
            }
        }

        mark.mark(TimestampPoint::ShadowBuildStart);
        feature.shadow.record_build(device, cb, res.instance_set);
        mark.mark(TimestampPoint::ShadowBuildEnd);

        feature.cluster.record_build(device, cb);

        if let Some(t) = feature.transparent.as_ref() {
            t.record_compute(device, cb, res.instance_set, feature.cluster.set);
        }
        mark.mark(TimestampPoint::Compute);

        // ---- ③ shadow depth：进场 → 逐级联 indirect draw → 出场 ----
        feature.shadow.record_depth(device, cb, &mark);
        mark.mark(TimestampPoint::Shadow);

        // ---- ④ G-buffer：不透明物体写四色附件 + 深度，随后 5 图合批转只读 ----
        let gbuffer_pool = if res.indirect_count > 0 {
            Some(res.pool_buffers()?)
        } else {
            None
        };
        let gbuffer_draw = GBufferFrameDraw {
            pipeline: res.pipeline,
            bindless_set: res.bindless_set,
            frame_set: res.frame_set,
            instance_set: res.instance_set,
            pool_buffers: gbuffer_pool,
            indirect_count: res.indirect_count,
            indirect_buffer: res.indirect_buffer,
            targets: res.gbuffer,
            depth_image: frame.depth.image,
            depth_view: frame.depth.view,
            extent,
            slot,
        };
        // # Safety: cb 处于录制态，G-buffer 与几何池缓冲在本帧提交完成前存活。
        unsafe { gbuffer_draw.record(device, cb, &mark)? };

        // ---- ④.5 表面缓存 GI：④ G-buffer 转只读之后、⑤ 合成之前 ----
        if let Some(gi) = feature.gi.draw.as_ref() {
            gi.record(device, cb, &mark);
        } else {
            // 坑：池位宽必须等于实际写入数，跳过 GI 时也要写齐子段位，避免整槽 NOT_READY。
            mark.mark(TimestampPoint::GiWorldPrep);
            mark.mark(TimestampPoint::GiEstimate);
            mark.mark(TimestampPoint::GiWorldFilter);
        }
        mark.mark(TimestampPoint::SurfaceCache);

        // ---- ④.6 屏幕空间环境光遮蔽：GI 之后、合成之前 ----
        if let Some(ssao) = feature.ssao.draw.as_ref() {
            ssao.record(device, cb);
        }
        mark.mark(TimestampPoint::Ssao);

        // ---- ④.65 独立全屏屏幕阴影遮罩：SSAO 之后、合成之前 ----
        feature.shadow.record_screen_shadow(device, cb);
        mark.mark(TimestampPoint::ShadowEval);

        // ---- ⑤ 合成 + SSR + 透明前向 ----
        let composite_pass = FullscreenPass {
            view: res.gbuffer.hdr_view(slot),
            extent,
            // 清屏色按线性域给值——HDR 目标的 SRGB view 在 ROP 写出时才编码。
            clear: Some([0.02, 0.06, 0.14, 1.0]),
            pipeline: res.composite,
            sets: &[
                res.frame_set,
                res.gbuffer.sampled_set(slot),
                feature.cluster.set,
                feature.shadow.set,
                feature.ibl.set,
                feature.gi.scgi_set,
                feature.ssao.set,
                feature.shadow.composite_mask_set,
            ],
        };
        // # Safety: cb 处于录制态，HDR 目标已在 ① 段转入 COLOR_ATTACHMENT_OPTIMAL，8 套采样集均合法。
        unsafe { composite_pass.record(device, cb) };
        mark.mark(TimestampPoint::Composite);

        // ⑤.1 屏幕空间反射：合成之后、透明层之前（结束后 HDR 停在 COLOR_ATTACHMENT_OPTIMAL 接透明 LOAD）。
        if let Some(ssr) = feature.reflection.as_ref() {
            ssr.record(device, cb);
        }
        mark.mark(TimestampPoint::Ssr);

        // ⑤.2 透明前向层：在同一 HDR 目标上 LOAD + 混合，深度重绑只测不写。
        if let Some(t) = feature.transparent.as_ref() {
            let (vertex_buffer, index_buffer) = res.pool_buffers()?;
            // # Safety: cb 处于录制态，HDR/深度/顶点索引缓冲与 6 套描述符集按本槽存活。
            unsafe {
                t.record_forward(
                    device,
                    cb,
                    crate::render::passes::transparent::TransparentForwardTargets {
                        extent,
                        hdr_view: res.gbuffer.hdr_view(slot),
                        depth_image: frame.depth.image,
                        depth_view: frame.depth.view,
                        vertex_buffer,
                        index_buffer,
                        sets: [
                            res.bindless_set,
                            res.frame_set,
                            res.instance_set,
                            feature.cluster.set,
                            feature.ibl.set,
                            feature.shadow.set,
                        ],
                    },
                );
            }
        }

        // HDR 目标 → 只读，供 Bloom 与 tonemap 采样。
        // # Safety: cb 处于录制态，HDR 目标在本帧提交完成前存活。
        unsafe { ImageBarrier::color_to_sampled(res.gbuffer.hdr_image(slot)).record(device, cb) };
        mark.mark(TimestampPoint::Lighting);

        // ---- ⑥ Hi-Z：深度转回只读 → 逐级归约金字塔 ----
        if feature.transparent.is_some() {
            // # Safety: cb 处于录制态，透明层用过的深度图转回只读供 Hi-Z 采样。
            unsafe { TransparentFrame::record_depth_exit(device, cb, frame.depth.image) };
        }
        feature.hiz.record_reduction(device, cb, slot);
        mark.mark(TimestampPoint::HiZ);

        // ---- ⑦⑧ 后链 + UI：Exposure → Bloom → Tonemap → ColorScope → SMAA → neighborhood + UI ----
        feature
            .post
            .record_to_ldr(device, cb, res.frame_set, res.gbuffer.sampled_set(slot));

        if let Some(view) = feature.gi.draw.as_ref().and_then(|gi| gi.view.as_ref()) {
            view.record(device, cb);
        }

        // 选中物体单通道剪影掩码（按需执行，无选中网格时整段跳过零开销）：
        // 复用主网格池与实例表，读取只读场景深度区分前景(1.0)与被挡(0.5)。
        let gbuffer_sampled = res.gbuffer.sampled_set(slot);
        if let Some(outline) = &feature.selection_outline
            && let Ok(pool_buffers) = res.pool_buffers()
        {
            outline.record_mask(
                device,
                cb,
                [
                    res.bindless_set,
                    res.frame_set,
                    res.instance_set,
                    gbuffer_sampled,
                ],
                pool_buffers,
                extent,
            );
        }

        // neighborhood + 选中外轮廓 + 3D 调试线框 + UI 闭环：自动配对 cmd_begin_rendering / cmd_end_rendering。
        feature
            .post
            .record_neighborhood_with(device, cb, target.view, extent, || {
                if let Some(outline) = &feature.selection_outline {
                    outline.record_composite(device, cb, extent);
                }
                if let Some(lines) = &feature.debug_lines {
                    lines.record(device, cb, res.frame_set, gbuffer_sampled, extent);
                }
                if let Some(ui) = &feature.ui {
                    ui.record(device, cb, res.bindless_set, extent);
                }
            });
        mark.mark(TimestampPoint::PostUi);

        // ---- ⑨ 出场 + 提交：swapchain → PRESENT_SRC_KHR → 结束 cb → 重置 fence → 零分配提交 ----
        let present_barrier = ImageBarrier {
            image: target.image,
            aspect: vk::ImageAspectFlags::COLOR,
            old_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            new_layout: vk::ImageLayout::PRESENT_SRC_KHR,
            src_stage: vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            src_access: vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            dst_stage: vk::PipelineStageFlags::BOTTOM_OF_PIPE,
            dst_access: vk::AccessFlags::empty(),
            base_mip: 0,
            level_count: 1,
            base_layer: 0,
            layer_count: 1,
        };
        // # Safety: cb 处于录制态，swapchain 渲染已闭合，可转回 PRESENT_SRC_KHR 并结束录制。
        unsafe {
            present_barrier.record(device, cb);
            mark.mark(TimestampPoint::FrameEnd);
            device.end_command_buffer(cb)?;
        }

        // 坑：fence 在提交前一刻才重置，这里到 queue_submit 之间不能有提前 return。
        let (wait_semaphores, wait_dst_stage, wait_values, wait_count) =
            collect_submit_waits(frame.image_available, feature.upload_wait);
        let mut timeline_submit = vk::TimelineSemaphoreSubmitInfo::default()
            .wait_semaphore_values(&wait_values[..wait_count]);
        // # Safety: 本槽 fence 上轮已完成，等待/信号量句柄存活且 wait_values 与 wait_semaphores 等长。
        unsafe {
            device.reset_fences(slice::from_ref(&frame.in_flight))?;
            device.queue_submit(
                self.queue,
                &[vk::SubmitInfo::default()
                    .wait_semaphores(&wait_semaphores[..wait_count])
                    .wait_dst_stage_mask(&wait_dst_stage[..wait_count])
                    .command_buffers(slice::from_ref(&frame.command_buffer))
                    .signal_semaphores(slice::from_ref(&target.render_finished))
                    .push_next(&mut timeline_submit)],
                frame.in_flight,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use ash::vk;
    use ash::vk::Handle;

    use super::*;

    #[test]
    fn collect_submit_waits_packs_one_wait_without_upload_ticket() {
        let img_sem = vk::Semaphore::from_raw(0x11);
        let upload_wait = UploadWait::from_raw_for_test(0, vk::Semaphore::from_raw(0x22));
        let (sems, stages, vals, count) = collect_submit_waits(img_sem, upload_wait);
        assert_eq!(count, 1);
        assert_eq!(sems[0], img_sem);
        assert_eq!(stages[0], vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT);
        assert_eq!(vals[0], 0);
    }

    #[test]
    fn collect_submit_waits_packs_two_waits_when_upload_ticket_nonzero() {
        let img_sem = vk::Semaphore::from_raw(0x11);
        let up_sem = vk::Semaphore::from_raw(0x22);
        let upload_wait = UploadWait::from_raw_for_test(42, up_sem);
        let (sems, stages, vals, count) = collect_submit_waits(img_sem, upload_wait);
        assert_eq!(count, 2);
        assert_eq!(sems, [img_sem, up_sem]);
        assert_eq!(
            stages,
            [
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::PipelineStageFlags::ALL_COMMANDS
            ]
        );
        assert_eq!(vals, [0, 42]);
    }
}
