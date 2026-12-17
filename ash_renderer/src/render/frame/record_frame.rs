//! 整帧录制编排：[`FramePool::record_frame`] 按规范 ①～⑪ 阶段自顶向下录完「骨架核心 → 皮肤」
//! 全部着色步骤，并在四个固定边界按需派发衣服层（[`EffectSlot`]）视觉效果。
//!
//! 全程使用 Vulkan 1.3 动态渲染（无 RenderPass / Framebuffer）。核心附件的进场、转只读与出场
//! 布局契约统一收拢在 [`super::frame_targets`]，本模块主入口只保留清晰的顶层阶段目录与各段录制函数。

use std::slice;

use ash::vk;

use super::frame_pool::{FramePool, UploadWait};
use super::frame_targets;
use super::render_features::RenderFeatures;
use super::scene_resources::SceneResources;
use crate::common::error::Result;
use crate::render::core::device::swapchain::PresentTarget;
use crate::render::core::record::fullscreen::FullscreenPass;
use crate::render::effects::{EffectFrameView, EffectSlot};
use crate::render::passes::gbuffer::GBufferFrameDraw;
use crate::render::passes::transparent::{TransparentForwardTargets, TransparentFrame};
use crate::render::stats::gpu_timer::{FrameMark, TimestampPoint};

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
    /// 录制并提交一帧（规范阶段 ①～⑪ + 四个衣服挂点，详查 [`Self::record_frame_steps`]）。
    ///
    /// # Errors
    /// 录制、资源句柄缺失、fence 重置或 `queue_submit` 失败（调用方须按致命错误冒泡）。
    pub fn record_frame(
        &self,
        target: &PresentTarget,
        feature: &mut RenderFeatures<'_>,
        res: &SceneResources<'_>,
    ) -> Result<()> {
        // # Safety: 前提由帧循环在调用前建立（draw_frame 先 wait_for_slot 再 acquire_index）。
        unsafe { self.record_frame_steps(target, feature, res) }
    }

    /// 整帧录制总目录（骨架 → 皮肤 → 四类穿衣挂点 → 调试壳 → 提交）：
    ///
    /// 1. **① 帧首进场（骨架）**：开始录制、重置计时起点、7 图合批进场屏障、透明排序预填
    /// 2. **② 前置计算（骨架+皮肤）**：IBL → 光追 TLAS/调试 → 剔除/遮挡/LOD/indirect → 阴影命令 → 分簇 → 透明收集
    /// 3. **③ 阴影深度（皮肤）**：CSM 级联深度光栅化
    /// 4. **④ 几何 G-buffer（骨架）**：不透明物体写 G-buffer + 5 图转只读
    ///    - *`[挂点 1 · PreLighting]`*（G-buffer & Depth 只读，HDR 写就绪）
    /// 5. **⑤ 屏幕前光照（皮肤）**：SCGI → SSAO → 屏幕阴影遮罩
    /// 6. **⑥ 主着色与反射（骨架合成 + 皮肤 SSR）**
    ///    - *`[挂点 2 · PostOpaqueAtmosphere]`*（大气透视 / 体积雾 / 夜空 / 云层）
    /// 7. **⑦ 透明前向（骨架）**：HDR LOAD+混合，深度用完即归还 `SHADER_READ_ONLY`
    ///    - *`[挂点 3 · PostTransparent]`*（雨雪 / 闪电 / 彩虹 / 太阳光晕）
    ///    - *HDR 边界*：`COLOR_ATTACHMENT → SHADER_READ_ONLY`
    /// 8. **⑧ Hi-Z 深度归约（骨架）**
    /// 9. **⑨ 后处理前半（皮肤+骨架）**：Exposure → Bloom → Tonemap → ColorScope → SMAA edge/blend
    ///    - *`[挂点 4 · PostTonemap]`*（LDR 只读，交换链写就绪）
    /// 10. **⑩ 呈现出口与调试叠层（骨架+工具壳）**：neighborhood + 描边 + 3D 调试线 + UI
    /// 11. **⑪ 出场提交（骨架）**：交换链转呈现布局、结束录制、重置 fence 并提交
    ///
    /// # Safety
    /// 本槽 fence 已由 `wait_for_slot` 等完；`target` 四件套属于同一次 `acquire_index`；
    /// `feature` 与 `res` 内句柄均按当前 slot 取且在提交完成前存活。
    unsafe fn record_frame_steps(
        &self,
        target: &PresentTarget,
        feature: &mut RenderFeatures<'_>,
        res: &SceneResources<'_>,
    ) -> Result<()> {
        let slot = self.current;
        let cb = self.frames[slot].command_buffer;
        let extent = target.extent;

        // ---- ① 帧首进场（骨架） ----
        let mark = unsafe { self.stage_01_frame_entry(cb, slot, target, feature, res)? };

        // ---- ② 前置计算（骨架+皮肤） ----
        unsafe { self.stage_02_pre_compute(cb, slot, feature, res, &mark) };

        // ---- ③ 阴影深度（皮肤） ----
        self.stage_03_shadow_depth(cb, feature, &mark);

        // ---- ④ 几何 G-buffer（骨架） ----
        unsafe { self.stage_04_gbuffer(cb, slot, extent, res, &mark)? };

        // ---- [穿衣挂点 1 · PreLighting] ----
        self.dispatch_effect_slot(cb, slot, extent, target, feature, res, EffectSlot::PreLighting);

        // ---- ⑤ 屏幕前光照（皮肤：SCGI / SSAO / 屏幕阴影） ----
        self.stage_05_pre_lighting(cb, feature, &mark);

        // ---- ⑥ 主着色与反射（骨架合成 + 皮肤 SSR） ----
        unsafe { self.stage_06_shading_and_reflection(cb, slot, extent, feature, res, &mark) };

        // ---- [穿衣挂点 2 · PostOpaqueAtmosphere] ----
        self.dispatch_effect_slot(
            cb,
            slot,
            extent,
            target,
            feature,
            res,
            EffectSlot::PostOpaqueAtmosphere,
        );

        // ---- ⑦ 透明前向（骨架） ----
        unsafe { self.stage_07_transparent_forward(cb, slot, extent, feature, res)? };

        // ---- [穿衣挂点 3 · PostTransparent] ----
        self.dispatch_effect_slot(
            cb,
            slot,
            extent,
            target,
            feature,
            res,
            EffectSlot::PostTransparent,
        );

        // ⑦→⑧ 边界：HDR 转只读供后处理采样
        unsafe { frame_targets::transition_hdr_to_sampled(&self.device, cb, res.gbuffer.hdr_image(slot)) };
        mark.mark(TimestampPoint::Lighting);

        // ---- ⑧ Hi-Z 深度金字塔归约（骨架） ----
        self.stage_08_hiz_reduce(cb, slot, feature, &mark);

        // ---- ⑨ 后处理前半（皮肤+骨架：Exposure / Bloom / Tonemap / ColorScope / SMAA） ----
        self.stage_09_post_to_ldr(cb, slot, feature, res);

        // ---- [穿衣挂点 4 · PostTonemap] ----
        self.dispatch_effect_slot(cb, slot, extent, target, feature, res, EffectSlot::PostTonemap);

        // ---- ⑩ 呈现出口与调试叠层（骨架+调试工具壳） ----
        self.stage_10_present_and_overlay(cb, slot, extent, target, feature, res, &mark);

        // ---- ⑪ 出场屏障与队列提交（骨架） ----
        unsafe { self.stage_11_exit_and_submit(cb, slot, target, feature, &mark) }
    }

    /// ① 帧首进场：开始主命令缓冲、初始化递增时间戳游标、7 张核心图像合批进场屏障、透明排序预填。
    ///
    /// # Safety
    /// 本槽 fence 已完成且命令缓冲可录制，`target` 与 `res` 句柄在本帧提交前存活。
    unsafe fn stage_01_frame_entry<'a>(
        &self,
        cb: vk::CommandBuffer,
        slot: usize,
        target: &PresentTarget,
        feature: &RenderFeatures<'a>,
        res: &SceneResources<'_>,
    ) -> Result<FrameMark<'a>> {
        let device = &self.device;
        unsafe {
            device.begin_command_buffer(
                cb,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
        }
        let mark = FrameMark::begin(cb, slot, feature.timer);
        unsafe {
            frame_targets::record_frame_entry_barriers(
                device,
                cb,
                target.image,
                self.frames[slot].depth.image,
                res.gbuffer,
                slot,
            );
            if let Some(t) = feature.transparent.as_ref() {
                t.record_prep_fills(device, cb);
            }
        }
        Ok(mark)
    }

    /// ② 前置计算：IBL 烘焙 → 光追 TLAS/调试 → 视锥/遮挡/LOD/indirect → 阴影命令 → 分簇 → 透明收集。
    ///
    /// # Safety
    /// `cb` 处于录制态，所有可见性环与间接缓冲句柄均按本槽存活。
    unsafe fn stage_02_pre_compute(
        &self,
        cb: vk::CommandBuffer,
        slot: usize,
        feature: &mut RenderFeatures<'_>,
        res: &SceneResources<'_>,
        mark: &FrameMark<'_>,
    ) {
        let device = &self.device;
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
    }

    /// ③ 阴影深度：进场屏障 → 逐级联 indirect 深度光栅化 → 出场转只读。
    fn stage_03_shadow_depth(
        &self,
        cb: vk::CommandBuffer,
        feature: &RenderFeatures<'_>,
        mark: &FrameMark<'_>,
    ) {
        feature.shadow.record_depth(&self.device, cb, mark);
        mark.mark(TimestampPoint::Shadow);
    }

    /// ④ 几何 G-buffer：不透明物体写四色附件与深度，随后 5 图合批转为 `SHADER_READ_ONLY_OPTIMAL`。
    ///
    /// # Safety
    /// `cb` 处于录制态，G-buffer 与几何池缓冲在本帧提交完成前存活。
    unsafe fn stage_04_gbuffer(
        &self,
        cb: vk::CommandBuffer,
        slot: usize,
        extent: vk::Extent2D,
        res: &SceneResources<'_>,
        mark: &FrameMark<'_>,
    ) -> Result<()> {
        let gbuffer_pool = if res.indirect_count > 0 {
            Some(res.pool_buffers()?)
        } else {
            None
        };
        let depth = &self.frames[slot].depth;
        let gbuffer_draw = GBufferFrameDraw {
            pipeline: res.pipeline,
            bindless_set: res.bindless_set,
            frame_set: res.frame_set,
            instance_set: res.instance_set,
            pool_buffers: gbuffer_pool,
            indirect_count: res.indirect_count,
            indirect_buffer: res.indirect_buffer,
            targets: res.gbuffer,
            depth_image: depth.image,
            depth_view: depth.view,
            extent,
            slot,
        };
        unsafe { gbuffer_draw.record(&self.device, cb, mark) }
    }

    /// ⑤ 屏幕前光照：表面缓存 GI（SCGI）→ 环境光遮蔽（SSAO）→ 独立屏幕阴影遮罩。
    fn stage_05_pre_lighting(
        &self,
        cb: vk::CommandBuffer,
        feature: &RenderFeatures<'_>,
        mark: &FrameMark<'_>,
    ) {
        let device = &self.device;
        if let Some(gi) = feature.gi.draw.as_ref() {
            gi.record(device, cb, mark);
        }
        mark.mark(TimestampPoint::SurfaceCache);

        if let Some(ssao) = feature.ssao.draw.as_ref() {
            ssao.record(device, cb);
        }
        mark.mark(TimestampPoint::Ssao);

        feature.shadow.record_screen_shadow(device, cb);
        mark.mark(TimestampPoint::ShadowEval);
    }

    /// ⑥ 主着色与反射：全屏延迟光照合成（含程序化天空）→ SSR 屏幕空间反射，HDR 保持 `COLOR_ATTACHMENT_OPTIMAL`。
    ///
    /// # Safety
    /// `cb` 处于录制态，HDR 处于 `COLOR_ATTACHMENT_OPTIMAL`，全部 8 套采样描述符集存活有效。
    unsafe fn stage_06_shading_and_reflection(
        &self,
        cb: vk::CommandBuffer,
        slot: usize,
        extent: vk::Extent2D,
        feature: &RenderFeatures<'_>,
        res: &SceneResources<'_>,
        mark: &FrameMark<'_>,
    ) {
        let device = &self.device;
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
        unsafe { composite_pass.record(device, cb) };
        mark.mark(TimestampPoint::Composite);

        if let Some(ssr) = feature.reflection.as_ref() {
            ssr.record(device, cb);
        }
        mark.mark(TimestampPoint::Ssr);
    }

    /// ⑦ 透明前向：在同一 HDR 目标上 `LOAD` + 混合，深度重绑只测不写，结束后立即将深度归还 `SHADER_READ_ONLY_OPTIMAL`。
    ///
    /// # Safety
    /// `cb` 处于录制态，HDR/深度/顶点索引缓冲与 6 套描述符集按本槽存活。
    unsafe fn stage_07_transparent_forward(
        &self,
        cb: vk::CommandBuffer,
        slot: usize,
        extent: vk::Extent2D,
        feature: &RenderFeatures<'_>,
        res: &SceneResources<'_>,
    ) -> Result<()> {
        let Some(t) = feature.transparent.as_ref() else {
            return Ok(());
        };
        let (vertex_buffer, index_buffer) = res.pool_buffers()?;
        let depth = &self.frames[slot].depth;
        unsafe {
            t.record_forward(
                &self.device,
                cb,
                TransparentForwardTargets {
                    extent,
                    hdr_view: res.gbuffer.hdr_view(slot),
                    depth_image: depth.image,
                    depth_view: depth.view,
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
            // 立即归还深度为 SHADER_READ_ONLY，使后续 PostTransparent 挂点与 Hi-Z 归约均看到一致只读深度。
            TransparentFrame::record_depth_exit(&self.device, cb, depth.image);
        }
        Ok(())
    }

    /// ⑧ 深度金字塔 Hi-Z 归约：逐级下采样本帧只读深度供下帧遮挡与 SSR 消费。
    fn stage_08_hiz_reduce(
        &self,
        cb: vk::CommandBuffer,
        slot: usize,
        feature: &RenderFeatures<'_>,
        mark: &FrameMark<'_>,
    ) {
        feature.hiz.record_reduction(&self.device, cb, slot);
        mark.mark(TimestampPoint::HiZ);
    }

    /// ⑨ 后处理前半：Exposure → Bloom → Tonemap → ColorScope → SMAA edge/blend（含可选 GI 调试视口）。
    fn stage_09_post_to_ldr(
        &self,
        cb: vk::CommandBuffer,
        slot: usize,
        feature: &RenderFeatures<'_>,
        res: &SceneResources<'_>,
    ) {
        let device = &self.device;
        feature
            .post
            .record_to_ldr(device, cb, res.frame_set, res.gbuffer.sampled_set(slot));
        if let Some(view) = feature.gi.draw.as_ref().and_then(|gi| gi.view.as_ref()) {
            view.record(device, cb);
        }
    }

    /// ⑩ 呈现出口与调试叠层：按需录制选中物体剪影掩码，随后闭环录制 neighborhood + 选中外轮廓 + 3D 调试线 + UI。
    #[allow(clippy::too_many_arguments)]
    fn stage_10_present_and_overlay(
        &self,
        cb: vk::CommandBuffer,
        slot: usize,
        extent: vk::Extent2D,
        target: &PresentTarget,
        feature: &RenderFeatures<'_>,
        res: &SceneResources<'_>,
        mark: &FrameMark<'_>,
    ) {
        let device = &self.device;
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
    }

    /// ⑪ 出场提交：交换链转 `PRESENT_SRC_KHR` → 落帧尾时间戳 → 结束命令缓冲 → 重置 fence → 零分配提交。
    ///
    /// # Safety
    /// 本槽 fence 上轮已完成，等待/信号量句柄存活，且 `cb` 已闭合全部动态渲染。
    unsafe fn stage_11_exit_and_submit(
        &self,
        cb: vk::CommandBuffer,
        slot: usize,
        target: &PresentTarget,
        feature: &RenderFeatures<'_>,
        mark: &FrameMark<'_>,
    ) -> Result<()> {
        let device = &self.device;
        let frame = &self.frames[slot];
        unsafe {
            frame_targets::transition_swapchain_to_present(device, cb, target.image);
            mark.finish();
            device.end_command_buffer(cb)?;
        }

        // 坑：fence 在提交前一刻才重置，这里到 queue_submit 之间不能有提前 return。
        let (wait_semaphores, wait_dst_stage, wait_values, wait_count) =
            collect_submit_waits(frame.image_available, feature.upload_wait);
        let mut timeline_submit = vk::TimelineSemaphoreSubmitInfo::default()
            .wait_semaphore_values(&wait_values[..wait_count]);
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

    /// 衣服层挂点派发：仅当指定 [`EffectSlot`] 存在活跃效果时组装只读 [`EffectFrameView`] 并录制，
    /// 空挂点时零指令、零屏障、零额外拷贝。
    #[allow(clippy::too_many_arguments)]
    fn dispatch_effect_slot(
        &self,
        cb: vk::CommandBuffer,
        slot: usize,
        extent: vk::Extent2D,
        target: &PresentTarget,
        feature: &RenderFeatures<'_>,
        res: &SceneResources<'_>,
        effect_slot: EffectSlot,
    ) {
        let Some(effects) = feature.effects.as_ref() else {
            return;
        };
        if !effects.registry.has_active_in_slot(effect_slot) {
            return;
        }
        let (ldr_image, ldr_view) = feature.post.ldr_handles();
        let depth = &self.frames[slot].depth;
        let view = EffectFrameView {
            device: &self.device,
            cb,
            slot,
            extent,
            frame_uniform_set: res.frame_set,
            bindless_set: res.bindless_set,
            instance_set: res.instance_set,
            gbuffer_sampled_set: res.gbuffer.sampled_set(slot),
            shadow_set: feature.shadow.set,
            cluster_set: feature.cluster.set,
            ibl_set: feature.ibl.set,
            ray_scene_set: effects.ray_scene_set,
            hdr_image: res.gbuffer.hdr_image(slot),
            hdr_view: res.gbuffer.hdr_view(slot),
            ldr_image,
            ldr_view,
            swapchain_image: target.image,
            swapchain_view: target.view,
            depth_image: depth.image,
            depth_view: depth.view,
            render_mode: effects.render_mode,
            time_secs: effects.time_secs,
            dt_secs: effects.dt_secs,
        };
        effects.registry.record_slot(effect_slot, &view);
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
