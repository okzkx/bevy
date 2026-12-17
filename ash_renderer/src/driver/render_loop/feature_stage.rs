//! `draw_frame` 阶段 2 实现：用强类型子阶段显式表达「骨架 → 皮肤」备料依赖顺序，
//! 彻底消除旧 `FeaturePrepCtx` 参数倒手：
//! - **子阶段 A（骨架光追就绪）**：[`prep_phase_a_ray_tracing`] 产出 [`RayTracingReady`]，确保 `ray_set`
//!   在首帧与 resize 后即刻可用；
//! - **子阶段 B（皮肤前光照与帧 UBO）**：[`prep_phase_b_skin_lighting_and_frame_ubo`] 消费 `&RayTracingReady`，
//!   完成 SSAO → GI → SSR 备料并统一写入主帧 UBO（含 `scgi_pack`）；
//! - **子阶段 C（骨架可见性/透明与阴影/分簇/调试/后处理）**：消费 `&RayTracingReady` 与共享核心束完成其余录制束备料。

use ash::vk;
use bevy::prelude::*;

use crate::{
    driver::{
        diagnostics::FrameStopwatch,
        streaming::sample_gaps,
        view::{write_frame_ubo, FrameUboWriteArgs},
    },
    render::{
        DescSet, GiEmissiveIncrement, GiPreparedFrame, Prepared, RayTracingPrepared,
        ReflectionPrepared, SegmentOutcome, SsaoFrameDraw, TlasDirtyHint,
    },
};

use super::frame_input::{FrameCoreInput, PassFrame, RayTracingInput};
use super::prepare::{
    create_cluster_build_draw, create_overlay_draw, prepare_debug_draw, prepare_ray_tracing,
    prepare_visibility, shadow_frame_draw, transparent_draw, DebugDrawFrameArgs, GiFrameArgs,
    RayTracingFrameArgs, ReflectionFrameArgs, ShadowDrawArgs, TransparentInput,
};
use super::stage_state::{
    build_visibility_ring_ops, compute_scgi_pack, FrameOutcomes, PreparedFeatures, ScenePrepared,
};

/// 子阶段 A 强类型凭证：只有完成求交器备料后才产出，供 GI 与 RT 阴影消费 `ray_set`。
struct RayTracingReady<'rt> {
    prepared: RayTracingPrepared<'rt>,
}

impl RayTracingReady<'_> {
    fn ray_set(&self) -> Option<DescSet> {
        self.prepared.ready_set
    }
}

/// 子阶段 B 产出：皮肤屏幕前光照/反射录制束与主帧 UBO 已写入凭证。
struct SkinLightingReady {
    ssao: Prepared<SsaoFrameDraw>,
    ssao_set: DescSet,
    gi: GiPreparedFrame,
    refl: ReflectionPrepared,
}

/// 执行阶段 2：按 A（骨架光追）→ B（皮肤光照 + 主帧 UBO）→ C（可见性/阴影/透明/调试/后链）推进。
pub(super) fn run_feature_stage<'rt, 't>(
    sc: &ScenePrepared,
    slot: usize,
    extent: vk::Extent2D,
    watch: &mut FrameStopwatch,
    core: &mut FrameCoreInput<'_, '_>,
    ray_tracing: &'rt mut RayTracingInput<'_>,
    transparent: &'t TransparentInput<'_>,
) -> Result<PreparedFeatures<'rt, 't>, BevyError> {
    // 子阶段 A：骨架光追 TLAS 与 `RAY_SCENE_SET_DESC` 就绪（早于 GI 与 RT 阴影）。
    let rt = prep_phase_a_ray_tracing(sc, slot, extent, core, ray_tracing)?;

    // 子阶段 B：皮肤 SSAO / GI / SSR 备料并写入含 SCGI 打包参数的主帧 UBO。
    let skin = prep_phase_b_skin_lighting_and_frame_ubo(sc, slot, extent, core, &rt)?;
    watch.rings_prepare_gi_done();

    // 子阶段 C：骨架可见性/缺口/透明 + 皮肤阴影/分簇/后链 + 调试叠层/UI。
    let frame_set = core.gpu.frame_uniform_table.frame_set(slot);
    let gbuffer_set = core.skin.post.gbuffer.sampled_set(slot);
    let pass_frame = PassFrame {
        slot,
        bound: core.scene.instance_table.used_object_slots(),
        view_proj: sc.view.view_proj,
        screen: [extent.width as f32, extent.height as f32],
        live: core.scene.ledger.assembly_view().slots,
    };
    let vis = prepare_visibility(
        &pass_frame,
        &mut core.aux.visibility,
        sc.view.camera.as_ref().map(|cam| (cam.pos, cam.rot)),
        core.scene.ledger.len(),
        sc.pending_rows,
        &mut core.scene.instance_table,
    )?;
    sample_gaps(
        &pass_frame,
        &mut core.aux.gap_snapshot,
        &mut core.scene.instance_table,
        vis.frustum_cull.draw.is_none(),
        &mut core.scratch.gap_scratch,
    )?;
    let ui = create_overlay_draw(
        &core.gpu.ctx,
        &mut core.gpu.tables,
        &mut core.gpu.uploader,
        &mut core.aux.overlay,
        slot,
        extent,
    )?;
    let visibility_ring_ops = build_visibility_ring_ops(
        &mut core.scene.instance_table,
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
    let shadow_prepared = shadow_frame_draw(
        &mut core.skin.shadow,
        ShadowDrawArgs {
            plan: sc.shadow_plan,
            instances: &core.scene.instance_table,
            pool: &core.scene.pool,
            frame_set,
            gbuffer_set,
            bindless_set: core.gpu.tables.descriptor_set(),
            ray_set: rt.ray_set(),
            extent,
            slot,
            count: sc.indirect_count,
        },
    )?;
    let cluster_prepared = create_cluster_build_draw(&core.skin.cluster, sc.indirect_count);
    let entity_lookup = |light_slot: u32| core.skin.cluster.entity_for_slot(light_slot);
    let debug_prepared = prepare_debug_draw(
        &mut core.aux.debug_draw,
        DebugDrawFrameArgs {
            ctx: &core.gpu.ctx,
            slot,
            extent,
            view_proj: sc.view.view_proj,
            scene_aabb: sc.scene_aabb,
            scene_clean: sc.scene_clean,
            ledger: &core.scene.ledger,
            pool: &core.scene.pool,
            std_materials: &core.scene.std_materials,
            directional_lights: &core.scene.lights,
            clusters: core.skin.cluster.gpu.clusters(),
            entity_for_light_slot: &entity_lookup,
            emissive_cache: &mut core.scratch.emissive_gizmo_cache,
        },
        &mut core.scratch.debug_line_scratch,
    )?;
    let post_prepared = core.skin.post.prepare(slot, sc.display_mode)?;

    let debug_overlay = SegmentOutcome::from_active(
        debug_prepared.outline.is_some() || debug_prepared.lines.is_some() || ui.is_some(),
        "无叠层",
    );
    let outcomes = FrameOutcomes {
        trace_ibl_bake: !sc.ibl_plan.is_empty(),
        render_mode: sc.render_mode,
        rt_tlas: rt.prepared.tlas_outcome,
        rt_debug: rt.prepared.debug_outcome,
        frustum_cull: vis.frustum_cull.outcome,
        occlusion: vis.occlusion.outcome,
        lod: vis.lod.outcome,
        indirect: vis.indirect.outcome,
        shadow: shadow_prepared.depth_outcome,
        screen_shadow: shadow_prepared.screen_outcome,
        cluster: cluster_prepared.outcome,
        transparent: transparent_prepared.outcome,
        gi: skin.gi.prepared.outcome,
        ssao: skin.ssao.outcome,
        reflection: skin.refl.prepared.outcome,
        bloom: post_prepared.outcomes.bloom,
        exposure: post_prepared.outcomes.exposure,
        color_scope: post_prepared.outcomes.color_scope,
        tonemap: post_prepared.outcomes.tonemap,
        smaa: post_prepared.outcomes.smaa,
        debug_overlay,
    };
    Ok(PreparedFeatures {
        ray_tracing: rt.prepared.draw,
        ray_scene_set: rt.prepared.ready_set,
        transparent: transparent_prepared.draw,
        visibility_ring_ops,
        frustum_cull: vis.frustum_cull.draw,
        occlusion: vis.occlusion.draw,
        lod: vis.lod.draw,
        indirect: vis.indirect.draw,
        shadow: shadow_prepared.draw,
        cluster_build: cluster_prepared.draw,
        ssao: skin.ssao.draw,
        ssao_set: skin.ssao_set,
        reflection: skin.refl.prepared.draw,
        reflection_submitted: skin.refl.submitted,
        gi: skin.gi.prepared.draw,
        scgi_set: skin.gi.scgi_set,
        post: post_prepared,
        selection_outline: debug_prepared.outline,
        debug_lines: debug_prepared.lines,
        ui,
        outcomes,
        visible_among_live: vis.visible_among_live,
        want_diag_copy: vis.want_diag_copy,
        bound: pass_frame.bound,
        submitted_normal_source: core.skin.gi.settings.normal_source,
    })
}

/// 子阶段 A：确保光追 TLAS 与 `RAY_SCENE_SET_DESC` 先于 GI 与 RT 阴影就绪。
fn prep_phase_a_ray_tracing<'rt>(
    sc: &ScenePrepared,
    slot: usize,
    extent: vk::Extent2D,
    core: &mut FrameCoreInput<'_, '_>,
    ray_tracing: &'rt mut RayTracingInput<'_>,
) -> Result<RayTracingReady<'rt>, BevyError> {
    let prepared = prepare_ray_tracing(
        ray_tracing,
        &core.gpu.ctx,
        &core.gpu.frames,
        &mut core.scene.instance_table,
        RayTracingFrameArgs {
            ledger: &core.scene.ledger,
            pool: &core.scene.pool,
            lod_groups: &core.scene.lod_groups,
            dirty_models: &sc.dirty_models,
            dirty_hint: TlasDirtyHint {
                scene_clean: sc.scene_clean,
                model_only: sc.model_only,
                lod_pending: sc.lod_pending,
                mask_alpha_test: core.skin.gi.settings.mask_alpha_test,
            },
            slot,
            instance_count: sc.indirect_count,
            extent,
        },
    )?;
    Ok(RayTracingReady { prepared })
}

/// 子阶段 B：消费 `RayTracingReady`，备料皮肤 SSAO / GI / SSR 并写入主帧 UBO。
fn prep_phase_b_skin_lighting_and_frame_ubo(
    sc: &ScenePrepared,
    slot: usize,
    extent: vk::Extent2D,
    core: &mut FrameCoreInput<'_, '_>,
    rt: &RayTracingReady<'_>,
) -> Result<SkinLightingReady, BevyError> {
    let frame_set = core.gpu.frame_uniform_table.frame_set(slot);
    let gbuffer_set = core.skin.post.gbuffer.sampled_set(slot);
    let (ssao, ssao_set) =
        core.skin
            .ssao
            .prepare(&core.gpu.ctx, extent, slot, frame_set, gbuffer_set)?;
    let gi = core.skin.gi.prepare(
        &mut core.scratch.gi_local,
        GiFrameArgs {
            ctx: &core.gpu.ctx,
            slot,
            extent,
            view: &sc.view,
            light: &sc.light,
            scene_extents: sc.scene_extents,
            scene_clean: sc.scene_clean,
            env_bake: !sc.ibl_plan.is_empty(),
            frame_set,
            gbuffer_set,
            ibl_set: core.skin.ibl.gpu.frame_set(),
            ldr: core.skin.post.gpu.ldr_target(slot),
            instance_set: core.scene.instance_table.frame_set(slot),
            texture_set: core.gpu.tables.descriptor_set(),
            ray_set: rt.ray_set(),
            instance_count: sc.indirect_count,
            lights: core.skin.cluster.gpu.clusters(),
            emissive_increment: GiEmissiveIncrement {
                slots: &sc.emissive_changed_slots,
                model_only: sc.model_only,
                lod_pending: sc.lod_pending,
            },
        },
    )?;
    let refl = core.skin.reflection.prepare(ReflectionFrameArgs {
        ctx: &core.gpu.ctx,
        view: &sc.view,
        display_mode: sc.display_mode,
        slot,
        extent,
        gbuffer: &core.skin.post.gbuffer,
        frame_set,
        ibl_set: core.skin.ibl.gpu.frame_set(),
        scgi_set: gi.scgi_set,
        ssao_set,
    })?;
    let scgi_pack = compute_scgi_pack(
        &core.skin.gi.settings,
        gi.scgi_consumer,
        core.skin.post.tod.outdoor_factor,
    );
    write_frame_ubo(
        &mut core.gpu.frame_uniform_table,
        slot,
        FrameUboWriteArgs {
            view: &sc.view,
            light: &sc.light,
            render_mode: sc.render_mode,
            sky: &core.scene.sky,
            ibl: &core.skin.ibl.settings,
            scgi: scgi_pack,
        },
    )?;
    Ok(SkinLightingReady {
        ssao,
        ssao_set,
        gi,
        refl,
    })
}
