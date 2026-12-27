//! 整帧录制编排：[`record_frame`] 自顶向下录完「基础 → 特性 → 调试叠加」全部渲染阶段，
//! 并在 10 个有序 [`RenderPassEvent`] 注入点按需派发独立托管的特性与扩展通道。
//!
//! 全程使用 Vulkan 1.3 动态渲染（无 RenderPass / Framebuffer）。核心附件的进场、转只读与出场
//! 布局契约统一收拢在 [`super::frame_targets`]，本模块主入口只保留清晰的顶层阶段目录与各段录制函数。

use std::slice;

use ash::vk;

use super::frame_pool::{FramePool, UploadWait};
use super::frame_targets;
use super::render_features::RenderFeatures;
use super::scene_resources::SceneResources;
use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::device::barrier::ImageBarrier;
use ash_render_core::core::device::swapchain::PresentTarget;
use ash_render_core::core::record::fullscreen::FullscreenPass;
use ash_render_core::feature_pass::RenderPassEvent;
use crate::gbuffer::GBufferFrameDraw;
use crate::transparent::{TransparentForwardTargets, TransparentFrame};
use ash_render_core::stats::gpu_timer::{FrameMark, TimestampPoint};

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

/// 录制并提交一整帧（基础 → 特性 → 扩展挂点 → 调试壳 → 呈现提交）。
///
/// 前提由帧循环在调用前建立（`draw_frame` 先 `wait_for_slot` 再 `acquire_index`）；
/// `target`、`feature` 与 `res` 内句柄须按当前帧槽取且在提交完成前存活。
///
/// # Errors
/// 录制、资源句柄缺失、fence 重置或 `queue_submit` 失败（调用方须按致命错误冒泡）。
pub fn record_frame(
    frames: &FramePool,
    target: &PresentTarget,
    feature: &mut RenderFeatures<'_>,
    res: &SceneResources<'_>,
) -> Result<()> {
    let slot = frames.current_index();
    let cb = frames.frame(slot).command_buffer;
    let device = frames.device();
    let extent = target.extent;

    // ---- 帧首进场（基础）：开始录制、7 图合批转写入、透明预填 ----
    let mark = unsafe { begin_frame_recording(frames, cb, slot, target, feature, res)? };

    // ---- 前置计算（基础+特性）：IBL / 光追 / 剔除遮挡 LOD indirect / 阴影命令 / 分簇 / 透明 ----
    unsafe { record_pre_compute(device, cb, slot, feature, res, &mark) };

    // ---- 阴影深度（特性经 [ShadowDepth] 派发）：CSM 级联光栅化 ----
    dispatch_feature_event(device, cb, feature, RenderPassEvent::ShadowDepth, Some(&mark));
    mark.ensure_reached(TimestampPoint::Shadow);

    // ---- 几何 G-buffer（基础）：不透明几何写入并转只读 ----
    unsafe { record_gbuffer(frames, cb, slot, extent, res, &mark)? };

    // ---- [注入点 · AfterGBuffer] ----
    dispatch_feature_event(device, cb, feature, RenderPassEvent::AfterGBuffer, Some(&mark));

    // ---- 屏幕前光照（特性 + [PreLighting]）：SCGI / SSAO / 屏幕阴影遮罩 ----
    record_pre_lighting(device, cb, feature, &mark);

    // ---- 主着色与反射（基础合成 + 特性 SSR + [AfterComposite]） ----
    unsafe { record_shading_and_reflection(device, cb, slot, extent, feature, res, &mark)? };

    // ---- [注入点 · PostOpaqueAtmosphere] ----
    dispatch_feature_event(
        device,
        cb,
        feature,
        RenderPassEvent::PostOpaqueAtmosphere,
        Some(&mark),
    );

    // ---- 透明前向（基础）：HDR LOAD 混合，用完立即归还只读深度 ----
    unsafe { record_transparent_forward(frames, cb, slot, extent, feature, res)? };

    // ---- [注入点 · PostTransparent] ----
    dispatch_feature_event(device, cb, feature, RenderPassEvent::PostTransparent, Some(&mark));

    // HDR 转只读供后处理采样
    unsafe { ImageBarrier::color_to_sampled(res.gbuffer.hdr_image(slot)).record(device, cb) };
    mark.mark(TimestampPoint::Lighting);

    // ---- Hi-Z 深度金字塔归约（基础） ----
    feature.hiz.record_reduction(device, cb, slot);
    mark.mark(TimestampPoint::HiZ);

    // ---- [注入点 · BeforePostLdr] ----
    dispatch_feature_event(device, cb, feature, RenderPassEvent::BeforePostLdr, Some(&mark));

    // ---- 后处理前半（基础呈现出口）：Exposure / Bloom / Tonemap / ColorScope ----
    feature
        .post
        .record_to_ldr(device, cb, res.frame_set, res.gbuffer.sampled_set(slot));

    // ---- [注入点 · AfterPostLdr]（含 GI 调试视图与后处理后扩展） ----
    dispatch_feature_event(device, cb, feature, RenderPassEvent::AfterPostLdr, Some(&mark));

    // ---- 呈现出口与调试叠层（基础+调试工具壳）：SMAA + neighborhood + 描边 + 调试线 + UI ----
    record_present_and_overlay(device, cb, slot, extent, target, feature, res, &mark)?;

    // ---- 出场屏障与队列提交（基础） ----
    unsafe { finish_and_submit_frame(frames, cb, slot, target, feature, &mark) }
}

/// 开始命令缓冲录制、初始化递增时间戳游标、7 张核心图像合批进场屏障与透明排序预填。
///
/// # Safety
/// 本槽 fence 已完成且命令缓冲可录制，`target` 与 `res` 句柄在本帧提交前存活。
unsafe fn begin_frame_recording<'a>(
    frames: &FramePool,
    cb: vk::CommandBuffer,
    slot: usize,
    target: &PresentTarget,
    feature: &RenderFeatures<'a>,
    res: &SceneResources<'_>,
) -> Result<FrameMark<'a>> {
    let device = frames.device();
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
            frames.frame(slot).depth.image,
            res.gbuffer,
            slot,
        );
        if let Some(t) = feature.transparent.as_ref() {
            t.record_prep_fills(device, cb);
        }
    }
    Ok(mark)
}

/// 前置计算：IBL 烘焙 → 光追 TLAS/调试 → 视锥/遮挡/LOD/indirect → 阴影命令 → 分簇 → 透明收集。
///
/// # Safety
/// `cb` 处于录制态，所有可见性环与间接缓冲句柄均按本槽存活。
unsafe fn record_pre_compute(
    device: &ash::Device,
    cb: vk::CommandBuffer,
    slot: usize,
    feature: &mut RenderFeatures<'_>,
    res: &SceneResources<'_>,
    mark: &FrameMark<'_>,
) {
    dispatch_feature_event(device, cb, feature, RenderPassEvent::PreCompute, Some(mark));
    mark.ensure_reached(TimestampPoint::IblCapture);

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
    dispatch_feature_event(device, cb, feature, RenderPassEvent::AfterVisibility, Some(mark));
    mark.ensure_reached(TimestampPoint::ShadowBuildEnd);

    feature.cluster.record_build(device, cb);

    if let Some(t) = feature.transparent.as_ref() {
        t.record_compute(device, cb, res.instance_set, feature.cluster.set);
    }
    mark.mark(TimestampPoint::Compute);
}

/// 几何 G-buffer：不透明物体写四色附件与深度，随后 5 图合批转为 `SHADER_READ_ONLY_OPTIMAL`。
///
/// # Safety
/// `cb` 处于录制态，G-buffer 与几何池缓冲在本帧提交完成前存活。
unsafe fn record_gbuffer(
    frames: &FramePool,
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
    let depth = &frames.frame(slot).depth;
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
    unsafe { gbuffer_draw.record(frames.device(), cb, mark) };
    Ok(())
}

/// 屏幕前光照：经 `PreLighting` 注入点按序派发 SCGI(100) → SSAO(200) → 屏幕阴影遮罩(300) 与扩展。
fn record_pre_lighting(
    device: &ash::Device,
    cb: vk::CommandBuffer,
    feature: &RenderFeatures<'_>,
    mark: &FrameMark<'_>,
) {
    dispatch_feature_event(device, cb, feature, RenderPassEvent::PreLighting, Some(mark));
    mark.ensure_reached(TimestampPoint::ShadowEval);
}

/// 主着色与反射：全屏延迟光照合成（含程序化天空）→ SSR 屏幕空间反射，HDR 保持 `COLOR_ATTACHMENT_OPTIMAL`。
///
/// # Safety
/// `cb` 处于录制态，HDR 处于 `COLOR_ATTACHMENT_OPTIMAL`，全部 8 套采样描述符集存活有效。
unsafe fn record_shading_and_reflection(
    device: &ash::Device,
    cb: vk::CommandBuffer,
    slot: usize,
    extent: vk::Extent2D,
    feature: &RenderFeatures<'_>,
    res: &SceneResources<'_>,
    mark: &FrameMark<'_>,
) -> Result<()> {
    let feature_out = feature
        .feature_host
        .map(|host| &host.blackboard().feature)
        .ok_or_else(|| VulkanError::Init("延迟合成缺少统一通道托管器黑板".to_owned()))?;
    let (
        Some(shadow_set),
        Some(ibl_set),
        Some(scgi_set),
        Some(ssao_set),
        Some(shadow_mask_set),
    ) = (
        feature_out.shadow_set,
        feature_out.ibl_set,
        feature_out.scgi_set,
        feature_out.ssao_set,
        feature_out.shadow_mask_set,
    )
    else {
        return Err(VulkanError::Init(
            "延迟合成缺少特性层标准描述符集（shadow/ibl/scgi/ssao/shadow_mask）".to_owned(),
        ));
    };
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
            shadow_set,
            ibl_set,
            scgi_set,
            ssao_set,
            shadow_mask_set,
        ],
    };
    unsafe { composite_pass.record(device, cb) };
    mark.mark(TimestampPoint::Composite);

    dispatch_feature_event(device, cb, feature, RenderPassEvent::AfterComposite, Some(mark));
    mark.ensure_reached(TimestampPoint::Ssr);
    Ok(())
}

/// 透明前向：在同一 HDR 目标上 `LOAD` + 混合，深度重绑只测不写，结束后立即将深度归还 `SHADER_READ_ONLY_OPTIMAL`。
///
/// # Safety
/// `cb` 处于录制态，HDR/深度/顶点索引缓冲与 6 套描述符集按本槽存活。
unsafe fn record_transparent_forward(
    frames: &FramePool,
    cb: vk::CommandBuffer,
    slot: usize,
    extent: vk::Extent2D,
    feature: &RenderFeatures<'_>,
    res: &SceneResources<'_>,
) -> Result<()> {
    let Some(t) = feature.transparent.as_ref() else {
        return Ok(());
    };
    let (Some(ibl_set), Some(shadow_set), Some(gi_set)) = feature
        .feature_host
        .map(|h| {
            (
                h.blackboard().feature.ibl_set,
                h.blackboard().feature.shadow_set,
                h.blackboard().feature.gi_set,
            )
        })
        .unwrap_or((None, None, None))
    else {
        return Err(VulkanError::Init(
            "透明前向缺少特性层标准描述符集（ibl/shadow/gi）".to_owned(),
        ));
    };
    let (vertex_buffer, index_buffer) = res.pool_buffers()?;
    let depth = &frames.frame(slot).depth;
    let device = frames.device();
    unsafe {
        t.record_forward(
            device,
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
                    ibl_set,
                    shadow_set,
                    gi_set,
                ],
            },
        );
        // 立即归还深度为 SHADER_READ_ONLY，使后续 PostTransparent 挂点与 Hi-Z 归约均看到一致只读深度。
        TransparentFrame::record_depth_exit(device, cb, depth.image);
    }
    Ok(())
}

/// 呈现出口与调试叠层：按需录制选中物体剪影掩码，随后闭环录制 SMAA + neighborhood + 选中外轮廓 + 3D 调试线 + UI。
#[allow(clippy::too_many_arguments)]
fn record_present_and_overlay(
    device: &ash::Device,
    cb: vk::CommandBuffer,
    slot: usize,
    extent: vk::Extent2D,
    target: &PresentTarget,
    feature: &RenderFeatures<'_>,
    res: &SceneResources<'_>,
    mark: &FrameMark<'_>,
) -> Result<()> {
    let gbuffer_sampled = res.gbuffer.sampled_set(slot);
    if let Some(outline) = &feature.selection_outline {
        let pool_buffers = res.pool_buffers()?;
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
    Ok(())
}

/// 出场提交：交换链转 `PRESENT_SRC_KHR` → 落帧尾时间戳 → 结束命令缓冲 → 重置 fence → 零分配提交。
///
/// # Safety
/// 本槽 fence 上轮已完成，等待/信号量句柄存活，且 `cb` 已闭合全部动态渲染。
unsafe fn finish_and_submit_frame(
    frames: &FramePool,
    cb: vk::CommandBuffer,
    slot: usize,
    target: &PresentTarget,
    feature: &RenderFeatures<'_>,
    mark: &FrameMark<'_>,
) -> Result<()> {
    let device = frames.device();
    let frame = frames.frame(slot);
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
            frames.queue(),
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

/// 独立通道注入点派发：空宿主或该点位无入队通道时 `O(1)` 早退，零指令、零屏障、零堆分配。
fn dispatch_feature_event(
    device: &ash::Device,
    cb: vk::CommandBuffer,
    feature: &RenderFeatures<'_>,
    event: RenderPassEvent,
    mark: Option<&FrameMark<'_>>,
) {
    let Some(host) = feature.feature_host else {
        return;
    };
    if !host.has_active_passes(event) {
        return;
    }
    host.execute_event(event, device, cb, mark);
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
