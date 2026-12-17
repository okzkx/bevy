//! `draw_frame` 阶段 2 实现：先执行 `prepare_ray_tracing` 令 `ray_set` 在首帧与 resize 后
//! 即刻就绪，再依次备料 SSAO / GI / SSR / 主帧 UBO / 可见性链 / 缺口 / UI / 透明 / 阴影 / 分簇 / 后链。

use ash::vk;
use bevy::prelude::*;

use crate::{
    driver::{
        diagnostics::FrameStopwatch,
        streaming::sample_gaps,
        view::{write_frame_ubo, FrameUboWriteArgs, SceneInput},
    },
    render::{debug_draw_prep::DebugLineVertex, GiEmissiveIncrement, GiFrameState, TlasDirtyHint},
    scene::GapSnapshot,
};

use super::frame_input::{FrameGpuInput, PassFrame, RayTracingInput};
use super::prepare::{
    create_cluster_build_draw, create_overlay_draw, prepare_debug_draw, prepare_ray_tracing,
    prepare_visibility, shadow_frame_draw, transparent_draw, ClusterInput, DebugDrawFrameArgs,
    DebugDrawInput, EmissiveGizmoCache, GiFrameArgs, GiInput, IblInput, OverlayInput, PostInput,
    RayTracingFrameArgs, ReflectionFrameArgs, ReflectionInput, ShadowInput, SsaoInput,
    TransparentInput, VisibilityInput,
};
use super::stage_state::{
    build_visibility_ring_ops, compute_scgi_pack, FrameOutcomes, PreparedFeatures, ScenePrepared,
};

/// 阶段 2 可变借用束（独立生命周期的 `ray_tracing`/`transparent` 留作独立参数）。
pub(super) struct FeaturePrepCtx<'a, 'w, 's> {
    pub(super) gpu: &'a mut FrameGpuInput<'w, 's>,
    pub(super) scene: &'a mut SceneInput<'w, 's>,
    pub(super) ibl: &'a mut IblInput<'w>,
    pub(super) visibility: &'a mut VisibilityInput<'w>,
    pub(super) shadow: &'a mut ShadowInput<'w>,
    pub(super) post: &'a mut PostInput<'w>,
    pub(super) cluster: &'a mut ClusterInput<'w, 's>,
    pub(super) gap_snapshot: &'a mut ResMut<'w, GapSnapshot>,
    pub(super) overlay: &'a mut OverlayInput<'w, 's>,
    pub(super) debug_draw: &'a mut DebugDrawInput<'w, 's>,
    pub(super) gi: &'a mut GiInput<'w>,
    pub(super) gi_local: &'a mut Local<'s, GiFrameState>,
    pub(super) ssao: &'a mut SsaoInput<'w>,
    pub(super) reflection: &'a mut ReflectionInput<'w>,
    pub(super) gap_scratch: &'a mut Vec<u8>,
    pub(super) debug_line_scratch: &'a mut Vec<DebugLineVertex>,
    pub(super) emissive_gizmo_cache: &'a mut EmissiveGizmoCache,
}

/// 执行阶段 2：`prepare_ray_tracing` 严格早于 GI 与 RT 阴影消费 `ray_set`。
pub(super) fn run_feature_stage<'rt, 't>(
    sc: &ScenePrepared,
    slot: usize,
    extent: vk::Extent2D,
    watch: &mut FrameStopwatch,
    c: FeaturePrepCtx<'_, '_, '_>,
    ray_tracing: &'rt mut RayTracingInput<'_>,
    transparent: &'t TransparentInput<'_>,
) -> Result<PreparedFeatures<'rt, 't>, BevyError> {
    // 顺序约束：先保证 TLAS 容量与 `RAY_SCENE_SET_DESC` 绑定就绪，GI 与 RT 阴影在同帧即刻拿到 `ray_set`。
    let rt = prepare_ray_tracing(
        ray_tracing,
        &c.gpu.ctx,
        &c.gpu.frames,
        &mut c.scene.instance_table,
        RayTracingFrameArgs {
            ledger: &c.scene.ledger,
            pool: &c.scene.pool,
            lod_groups: &c.scene.lod_groups,
            dirty_models: &sc.dirty_models,
            dirty_hint: TlasDirtyHint {
                scene_clean: sc.scene_clean,
                model_only: sc.model_only,
                lod_pending: sc.lod_pending,
                mask_alpha_test: c.gi.settings.mask_alpha_test,
            },
            slot,
            instance_count: sc.indirect_count,
            extent,
        },
    )?;

    let frame_set = c.gpu.frame_uniform_table.frame_set(slot);
    let gbuffer_set = c.post.gbuffer.sampled_set(slot);
    let (ssao_prepared, ssao_set) =
        c.ssao
            .prepare(&c.gpu.ctx, extent, slot, frame_set, gbuffer_set)?;
    let gi_prepared = c.gi.prepare(
        c.gi_local,
        GiFrameArgs {
            ctx: &c.gpu.ctx,
            slot,
            extent,
            view: &sc.view,
            light: &sc.light,
            scene_extents: sc.scene_extents,
            scene_clean: sc.scene_clean,
            env_bake: !sc.ibl_plan.is_empty(),
            frame_set,
            gbuffer_set,
            ibl_set: c.ibl.gpu.frame_set(),
            ldr: c.post.gpu.ldr_target(slot),
            instance_set: c.scene.instance_table.frame_set(slot),
            texture_set: c.gpu.tables.descriptor_set(),
            ray_set: rt.ready_set,
            instance_count: sc.indirect_count,
            lights: c.cluster.gpu.clusters(),
            emissive_increment: GiEmissiveIncrement {
                slots: &sc.emissive_changed_slots,
                model_only: sc.model_only,
                lod_pending: sc.lod_pending,
            },
        },
    )?;
    let refl = c.reflection.prepare(ReflectionFrameArgs {
        ctx: &c.gpu.ctx,
        view: &sc.view,
        display_mode: sc.display_mode,
        slot,
        extent,
        gbuffer: &c.post.gbuffer,
        frame_set,
        ibl_set: c.ibl.gpu.frame_set(),
        scgi_set: gi_prepared.scgi_set,
        ssao_set,
    })?;
    let scgi_pack = compute_scgi_pack(
        &c.gi.settings,
        gi_prepared.scgi_consumer,
        c.post.tod.outdoor_factor,
    );
    write_frame_ubo(
        &mut c.gpu.frame_uniform_table,
        slot,
        FrameUboWriteArgs {
            view: &sc.view,
            light: &sc.light,
            render_mode: sc.render_mode,
            sky: &c.scene.sky,
            ibl: &c.ibl.settings,
            scgi: scgi_pack,
        },
    )?;
    watch.rings_prepare_gi_done();

    let pass_frame = PassFrame {
        slot,
        bound: c.scene.instance_table.used_object_slots(),
        view_proj: sc.view.view_proj,
        screen: [extent.width as f32, extent.height as f32],
        live: c.scene.ledger.assembly_view().slots,
    };
    let vis = prepare_visibility(
        &pass_frame,
        c.visibility,
        sc.view.camera.as_ref().map(|cam| (cam.pos, cam.rot)),
        c.scene.ledger.len(),
        sc.pending_rows,
        &mut c.scene.instance_table,
    )?;
    sample_gaps(
        &pass_frame,
        c.gap_snapshot,
        &mut c.scene.instance_table,
        vis.frustum_cull.draw.is_none(),
        c.gap_scratch,
    )?;
    let ui = create_overlay_draw(
        &c.gpu.ctx,
        &mut c.gpu.tables,
        &mut c.gpu.uploader,
        c.overlay,
        slot,
        extent,
    )?;
    let visibility_ring_ops = build_visibility_ring_ops(
        &mut c.scene.instance_table,
        slot,
        pass_frame.bound,
        (
            vis.frustum_cull.draw.is_none(),
            vis.occlusion.draw.is_none(),
            vis.lod.draw.is_none(),
            vis.want_diag_copy,
        ),
        sc.clear_lod_slots.clone(),
    )?;
    let transparent_prepared = transparent_draw(
        transparent,
        slot,
        sc.indirect_count,
        sc.has_transparent_material,
    )?;
    let (shadow_frame, shadow_outcome) = shadow_frame_draw(
        c.shadow,
        super::prepare::ShadowDrawArgs {
            plan: sc.shadow_plan,
            instances: &c.scene.instance_table,
            pool: &c.scene.pool,
            frame_set,
            gbuffer_set,
            bindless_set: c.gpu.tables.descriptor_set(),
            ray_set: rt.ready_set,
            extent,
            slot,
            count: sc.indirect_count,
        },
    )?;
    let cluster_prepared = create_cluster_build_draw(c.cluster, sc.indirect_count);
    let entity_lookup = |light_slot: u32| c.cluster.entity_for_slot(light_slot);
    let debug_prepared = prepare_debug_draw(
        c.debug_draw,
        DebugDrawFrameArgs {
            ctx: &c.gpu.ctx,
            slot,
            extent,
            view_proj: sc.view.view_proj,
            scene_aabb: sc.scene_aabb,
            scene_clean: sc.scene_clean,
            ledger: &c.scene.ledger,
            pool: &c.scene.pool,
            std_materials: &c.scene.std_materials,
            directional_lights: &c.scene.lights,
            clusters: c.cluster.gpu.clusters(),
            entity_for_light_slot: &entity_lookup,
            emissive_cache: c.emissive_gizmo_cache,
        },
        c.debug_line_scratch,
    )?;
    let post_prepared = c.post.prepare(slot, sc.display_mode)?;

    let debug_overlay = if debug_prepared.outline.is_some()
        || debug_prepared.lines.is_some()
        || ui.is_some()
    {
        crate::render::SegmentOutcome::Recorded
    } else {
        crate::render::SegmentOutcome::AutoSkipped("无叠层")
    };
    let outcomes = FrameOutcomes {
        trace_ibl_bake: !sc.ibl_plan.is_empty(),
        render_mode: sc.render_mode,
        rt_tlas: rt.tlas_outcome,
        rt_debug: rt.debug_outcome,
        frustum_cull: vis.frustum_cull.outcome,
        occlusion: vis.occlusion.outcome,
        lod: vis.lod.outcome,
        indirect: vis.indirect.outcome,
        shadow: shadow_outcome,
        cluster: cluster_prepared.outcome,
        transparent: transparent_prepared.outcome,
        gi: gi_prepared.prepared.outcome,
        ssao: ssao_prepared.outcome,
        reflection: refl.prepared.outcome,
        bloom: post_prepared.outcomes.bloom,
        exposure: post_prepared.outcomes.exposure,
        color_scope: post_prepared.outcomes.color_scope,
        tonemap: post_prepared.outcomes.tonemap,
        smaa: post_prepared.outcomes.smaa,
        debug_overlay,
    };
    Ok(PreparedFeatures {
        ray_tracing: rt.draw,
        ray_scene_set: rt.ready_set,
        transparent: transparent_prepared.draw,
        visibility_ring_ops,
        frustum_cull: vis.frustum_cull.draw,
        occlusion: vis.occlusion.draw,
        lod: vis.lod.draw,
        indirect: vis.indirect.draw,
        shadow: shadow_frame,
        cluster_build: cluster_prepared.draw,
        ssao: ssao_prepared.draw,
        ssao_set,
        reflection: refl.prepared.draw,
        reflection_submitted: refl.submitted,
        gi: gi_prepared.prepared.draw,
        scgi_set: gi_prepared.scgi_set,
        post: post_prepared,
        selection_outline: debug_prepared.outline,
        debug_lines: debug_prepared.lines,
        ui,
        outcomes,
        visible_among_live: vis.visible_among_live,
        want_diag_copy: vis.want_diag_copy,
        bound: pass_frame.bound,
        submitted_normal_source: c.gi.settings.normal_source,
    })
}
