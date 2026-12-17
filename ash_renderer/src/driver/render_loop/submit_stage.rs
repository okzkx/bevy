//! `draw_frame` 阶段 3 实现：组装 `SceneResources` 与 `RenderFeatures` → 录制提交 →
//! 发布 `on_submitted` → present → 帧样本入账。

use ash::vk;
use bevy::prelude::*;

use crate::{
    common::error::VulkanError,
    common::error_syntax::ResultTierExt,
    driver::{diagnostics::FrameStopwatch, view::SceneInput},
    render::{
        visibility_prep::HizFrameDraw, ClusterFrameDraw, EffectRegistry, FrameEffects,
        GiFeatureDraw, RenderFeatures, SceneResources, SsaoFeatureDraw, UiDraw, UploadWait,
    },
};

use super::frame_input::{FrameGpuInput, FrameTimingInput};
use super::prepare::{
    ClusterInput, GiInput, IblInput, OverlayInput, PostInput, ReflectionInput, SsaoInput,
    VisibilityInput,
};
use super::stage_state::{PreparedFeatures, ScenePrepared};

/// 阶段 3 录制、提交、present 与入账所需上下文。
pub(super) struct RecordCtx<'a, 'w, 's> {
    pub(super) gpu: &'a mut FrameGpuInput<'w, 's>,
    pub(super) timing: &'a mut FrameTimingInput<'w>,
    pub(super) scene: &'a mut SceneInput<'w, 's>,
    pub(super) ibl: &'a mut IblInput<'w>,
    pub(super) visibility: &'a mut VisibilityInput<'w>,
    pub(super) post: &'a mut PostInput<'w>,
    pub(super) cluster: &'a mut ClusterInput<'w, 's>,
    pub(super) overlay: &'a OverlayInput<'w, 's>,
    pub(super) gi: &'a mut GiInput<'w>,
    pub(super) ssao: &'a mut SsaoInput<'w>,
    pub(super) reflection: &'a mut ReflectionInput<'w>,
    pub(super) effects: &'a EffectRegistry,
}

/// 阶段 3 回执：present 错误（若有）及留给上层释放借用后回填的提交标记。
pub(super) struct SubmitReceipt {
    pub(super) present_failure: Option<VulkanError>,
    pub(super) has_rt_debug: bool,
    pub(super) has_transparent: bool,
}

/// 执行阶段 3：整帧录制提交、发布 `on_submitted` 状态、present 与帧样本入账。
pub(super) fn run_submit_stage(
    sc: &ScenePrepared,
    pf: PreparedFeatures<'_, '_>,
    slot: usize,
    index: u32,
    extent: vk::Extent2D,
    mut watch: FrameStopwatch,
    c: RecordCtx<'_, '_, '_>,
) -> Result<SubmitReceipt, BevyError> {
    let target = c.gpu.swapchain.target(index);
    let res = SceneResources {
        pipeline: c.post.gbuffer.pipeline_rec(),
        bindless_set: c.gpu.tables.descriptor_set(),
        frame_set: c.gpu.frame_uniform_table.frame_set(slot),
        instance_set: c.scene.instance_table.frame_set(slot),
        vertex_buffer: c.scene.pool.vertex_buffer(),
        index_buffer: c.scene.pool.index_buffer(),
        indirect_count: sc.indirect_count,
        indirect_buffer: c.scene.instance_table.indirect_buffer(slot),
        gbuffer: c.post.gbuffer.targets(),
        composite: c.cluster.gpu.composite_rec(),
    };
    let has_rt_debug = pf.ray_tracing.as_ref().is_some_and(|d| d.debug.is_some());
    let has_gi = pf.gi.is_some();
    let has_estimation = pf.gi.as_ref().is_some_and(|d| d.estimation.is_some());
    let has_scgi = pf.gi.as_ref().is_some_and(|d| d.upsample.is_some());
    let mut feature = RenderFeatures {
        timer: c.timing.timer.enabled.then_some(&*c.timing.timer),
        visibility_ring_ops: pf.visibility_ring_ops,
        frustum_cull: pf.frustum_cull,
        hiz: HizFrameDraw {
            occlusion: pf.occlusion,
            pyramid: c.visibility.gpu.hiz(),
            reduce: c.visibility.gpu.hiz_reduce(),
        },
        lod: pf.lod,
        indirect: pf.indirect,
        shadow: pf.shadow,
        cluster: ClusterFrameDraw {
            build: pf.cluster_build,
            set: c.cluster.gpu.clusters().frame_set(slot),
        },
        transparent: pf.transparent,
        ibl: c.ibl.gpu.frame_draw(sc.ibl_plan),
        ray_tracing: pf.ray_tracing,
        gi: GiFeatureDraw {
            draw: pf.gi,
            scgi_set: pf.scgi_set,
        },
        ssao: SsaoFeatureDraw {
            draw: pf.ssao,
            set: pf.ssao_set,
        },
        reflection: pf.reflection,
        post: pf.post.draw,
        selection_outline: pf.selection_outline,
        debug_lines: pf.debug_lines,
        ui: pf.ui.as_ref().map(|(paint, buffers)| UiDraw {
            overlay: c.overlay.gpu.pipeline_rec(),
            paint,
            buffers: *buffers,
        }),
        effects: (!c.effects.is_empty() && c.effects.master_enabled()).then(|| FrameEffects {
            registry: c.effects,
            ray_scene_set: pf.ray_scene_set,
            render_mode: sc.display_mode,
            time_secs: c.post.time.elapsed_secs(),
            dt_secs: c.post.time.delta_secs(),
        }),
        upload_wait: UploadWait::snapshot(&c.gpu.uploader),
    };
    c.gpu
        .frames
        .record_frame(&target, &mut feature, &res)
        .or_fatal("录制/提交失败，渲染链无法继续")?;
    let has_ssao = feature.ssao.draw.is_some();
    let has_exposure = feature.post.has_exposure();
    let has_cluster_build = feature.cluster.build.is_some();
    let has_transparent = feature.transparent.is_some();
    drop(feature);

    c.post.gpu.on_submitted(slot, has_exposure);
    c.ibl.gpu.on_submitted(sc.ibl_plan);
    c.cluster.gpu.on_submitted(slot, has_cluster_build);
    c.scene
        .instance_table
        .on_diag_submitted(slot, if pf.want_diag_copy { pf.bound } else { 0 });
    c.gi.gpu.on_submitted(
        slot,
        has_gi,
        pf.submitted_normal_source,
        has_estimation,
        has_scgi,
        extent,
    );
    c.ssao.gpu.on_submitted(slot, has_ssao);
    c.reflection.gpu.on_submitted(slot, pf.reflection_submitted);
    watch.record_done();

    let present_failure =
        c.gpu
            .swapchain
            .present_digest(c.gpu.ctx.queue, target.render_finished, index);
    watch.present_done();
    watch.push(&mut c.timing.perf, sc.indirect_count, pf.visible_among_live);
    Ok(SubmitReceipt {
        present_failure,
        has_rt_debug,
        has_transparent,
    })
}
