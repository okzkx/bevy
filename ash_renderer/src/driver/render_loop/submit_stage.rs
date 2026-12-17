//! `draw_frame` 阶段 3 实现：组装 `SceneResources` 与 `RenderFeatures` → 录制提交 →
//! 发布 `on_submitted` → present → 帧样本入账（直接借用 [`FrameCoreInput`]，零中间上下文倒手）。

use ash::vk;
use bevy::prelude::*;

use crate::{
    common::error::VulkanError,
    common::error_syntax::ResultTierExt,
    driver::diagnostics::FrameStopwatch,
    render::{
        visibility_prep::HizFrameDraw, ClusterFrameDraw, FrameEffects, GiFeatureDraw,
        RenderFeatures, SceneResources, SsaoFeatureDraw, UiDraw, UploadWait,
    },
};

use super::frame_input::FrameCoreInput;
use super::stage_state::{PreparedFeatures, ScenePrepared};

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
    core: &mut FrameCoreInput<'_, '_>,
) -> Result<SubmitReceipt, BevyError> {
    let target = core.gpu.swapchain.target(index);
    let res = SceneResources {
        pipeline: core.skin.post.gbuffer.pipeline_rec(),
        bindless_set: core.gpu.tables.descriptor_set(),
        frame_set: core.gpu.frame_uniform_table.frame_set(slot),
        instance_set: core.scene.instance_table.frame_set(slot),
        vertex_buffer: core.scene.pool.vertex_buffer(),
        index_buffer: core.scene.pool.index_buffer(),
        indirect_count: sc.indirect_count,
        indirect_buffer: core.scene.instance_table.indirect_buffer(slot),
        gbuffer: core.skin.post.gbuffer.targets(),
        composite: core.skin.cluster.gpu.composite_rec(),
    };
    let has_rt_debug = pf.ray_tracing.as_ref().is_some_and(|d| d.debug.is_some());
    let has_gi = pf.gi.is_some();
    let has_estimation = pf.gi.as_ref().is_some_and(|d| d.estimation.is_some());
    let has_scgi = pf.gi.as_ref().is_some_and(|d| d.upsample.is_some());
    let mut feature = RenderFeatures {
        timer: core.timing.timer.enabled.then_some(&*core.timing.timer),
        visibility_ring_ops: pf.visibility_ring_ops,
        frustum_cull: pf.frustum_cull,
        hiz: HizFrameDraw {
            occlusion: pf.occlusion,
            pyramid: core.aux.visibility.gpu.hiz(),
            reduce: core.aux.visibility.gpu.hiz_reduce(),
        },
        lod: pf.lod,
        indirect: pf.indirect,
        shadow: pf.shadow,
        cluster: ClusterFrameDraw {
            build: pf.cluster_build,
            set: core.skin.cluster.gpu.clusters().frame_set(slot),
        },
        transparent: pf.transparent,
        ibl: core.skin.ibl.gpu.frame_draw(sc.ibl_plan),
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
            overlay: core.aux.overlay.gpu.pipeline_rec(),
            paint,
            buffers: *buffers,
        }),
        effects: (!core.aux.effects.is_empty() && core.aux.effects.master_enabled()).then(|| {
            FrameEffects {
                registry: &core.aux.effects,
                ray_scene_set: pf.ray_scene_set,
                render_mode: sc.display_mode,
                time_secs: core.skin.post.time.elapsed_secs(),
                dt_secs: core.skin.post.time.delta_secs(),
            }
        }),
        upload_wait: UploadWait::snapshot(&core.gpu.uploader),
    };
    core.gpu
        .frames
        .record_frame(&target, &mut feature, &res)
        .or_fatal("录制/提交失败，渲染链无法继续")?;
    let has_ssao = feature.ssao.draw.is_some();
    let has_exposure = feature.post.has_exposure();
    let has_cluster_build = feature.cluster.build.is_some();
    let has_transparent = feature.transparent.is_some();
    drop(feature);

    core.skin.post.gpu.on_submitted(slot, has_exposure);
    core.skin.ibl.gpu.on_submitted(sc.ibl_plan);
    core.skin.cluster.gpu.on_submitted(slot, has_cluster_build);
    core.scene
        .instance_table
        .on_diag_submitted(slot, if pf.want_diag_copy { pf.bound } else { 0 });
    core.skin.gi.gpu.on_submitted(
        slot,
        has_gi,
        pf.submitted_normal_source,
        has_estimation,
        has_scgi,
        extent,
    );
    core.skin.ssao.gpu.on_submitted(slot, has_ssao);
    core.skin.reflection.gpu.on_submitted(slot, pf.reflection_submitted);
    watch.record_done();

    let present_failure =
        core.gpu
            .swapchain
            .present_digest(core.gpu.ctx.queue, target.render_finished, index);
    watch.present_done();
    watch.push(&mut core.timing.perf, sc.indirect_count, pf.visible_among_live);
    Ok(SubmitReceipt {
        present_failure,
        has_rt_debug,
        has_transparent,
    })
}
