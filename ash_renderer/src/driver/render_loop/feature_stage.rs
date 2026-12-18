//! `draw_frame` 功能备料阶段：按数据依赖顺序备齐各功能录制束（直接借用 [`FrameCoreInput`]，
//! 零中间上下文结构体倒手）：
//! - 先执行 [`prepare_ray_tracing`] 产出 [`RayTracingPrepared`]，确保 `ready_set` 在首帧与缩窗后即刻就绪；
//! - 再由 [`prepare_skin_lighting_and_frame_ubo`] 消费 `&RayTracingPrepared`，完成 SSAO → GI → SSR 备料并写入主帧 UBO；
//! - 最后备齐可见性、缺口采样、透明、阴影、分簇、调试绘、UI 与后处理录制束。

use ash::vk;
use bevy::prelude::*;

use crate::{
    common::error_syntax::ResultTierExt,
    driver::{
        diagnostics::FrameStopwatch,
        streaming::sample_gaps,
        view::{write_frame_ubo, FrameUboWriteArgs},
    },
    render::{
        DescSet, FrameBlackboardInit, FrameCameraInfo, FrameCoreSets, FrameCoreTargets,
        FrameSceneInfo, FrameSunInfo, FrameTimingInfo, GiEmissiveIncrement, GiPreparedFrame,
        Prepared, RayTracingPrepared, ReflectionPrepared, SegmentOutcome, SkinBlackboardOutputs,
        SsaoFrameDraw, TlasDirtyHint, MAX_FRAMES_IN_FLIGHT,
    },
};

use super::frame_input::{FrameCoreInput, PassFrame, RayTracingInput};
use super::prepare::{
    create_overlay_draw, prepare_debug_draw, prepare_ray_tracing, prepare_visibility,
    shadow_frame_draw, transparent_draw, DebugDrawFrameArgs, GiFrameArgs, RayTracingFrameArgs,
    ReflectionFrameArgs, ShadowDrawArgs, TransparentInput,
};
use super::stage_state::{
    build_visibility_ring_ops, compute_scgi_pack, FrameOutcomes, PreparedFeatures, ScenePrepared,
};

/// 皮肤屏幕前光照/反射录制束产出（同时代表本帧主帧 UBO 已写入）。
struct SkinLightingPrepared {
    ssao: Prepared<SsaoFrameDraw>,
    ssao_set: DescSet,
    gi: GiPreparedFrame,
    refl: ReflectionPrepared,
    scgi_pack: [u32; 4],
}

/// 备齐本帧全部功能录制束（光追先就绪，随后皮肤光照与主帧 UBO，最后可见性/阴影/透明/调试/后链与托管通道）。
#[expect(
    clippy::too_many_arguments,
    reason = "帧循环功能备料集中承接场景快照、帧槽/交换链序号与三块长寿系统参数"
)]
pub(super) fn run_feature_stage<'rt, 't>(
    sc: &ScenePrepared,
    slot: usize,
    swapchain_index: u32,
    extent: vk::Extent2D,
    watch: &mut FrameStopwatch,
    core: &mut FrameCoreInput<'_, '_>,
    ray_tracing: &'rt mut RayTracingInput<'_>,
    transparent: &'t TransparentInput<'_>,
) -> Result<PreparedFeatures<'rt, 't>, BevyError> {
    // 骨架光追 TLAS 与 `RAY_SCENE_SET_DESC` 先就绪（早于 GI 与 RT 阴影消费 `ready_set`）。
    let rt = prepare_ray_tracing(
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

    // 皮肤 SSAO / GI / SSR 备料并写入含 SCGI 打包参数的主帧 UBO。
    let skin = prepare_skin_lighting_and_frame_ubo(sc, slot, extent, core, &rt)?;
    watch.rings_prepare_gi_done();

    // 骨架可见性/缺口/透明 + 皮肤阴影/分簇/后链 + 调试叠层/UI。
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
            ray_set: rt.ready_set,
            extent,
            slot,
            count: sc.indirect_count,
        },
    )?;
    let cluster_prepared = core.skin.cluster.gpu.prepare_cluster_build(sc.indirect_count);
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

    // 填充标准帧资源板并驱动统一托管器完成全部独立通道备料（空宿主时零开销）。
    let target = core.gpu.swapchain.target(swapchain_index);
    let (ldr_view, ldr_image, _) = core.skin.post.gpu.ldr_target(slot);
    let prev_slot = (slot + MAX_FRAMES_IN_FLIGHT - 1) % MAX_FRAMES_IN_FLIGHT;
    let hiz = core.aux.visibility.gpu.hiz();
    let (hiz_set, hiz_image, hiz_levels) = if hiz.ready() {
        (
            Some(hiz.occlusion_set(prev_slot)),
            hiz.image(prev_slot),
            hiz.levels(),
        )
    } else {
        (None, vk::Image::null(), 0)
    };
    let camera = match sc.view.camera {
        Some(cam) => FrameCameraInfo {
            view_proj: sc.view.view_proj,
            inv_view_proj: sc.view.inv_view_proj,
            position: cam.pos,
            rotation: cam.rot,
            forward: cam.forward(),
            near: cam.near,
            fov: cam.fov,
            aspect_ratio: cam.aspect_ratio,
            valid: true,
        },
        None => FrameCameraInfo {
            view_proj: sc.view.view_proj,
            inv_view_proj: sc.view.inv_view_proj,
            ..FrameCameraInfo::default()
        },
    };
    core.aux.feature_host.begin_frame(FrameBlackboardInit {
        timing: FrameTimingInfo {
            slot,
            extent,
            time_secs: core.skin.post.time.elapsed_secs(),
            dt_secs: core.skin.post.time.delta_secs(),
        },
        camera,
        sun: FrameSunInfo {
            dir_to_light: sc.light.dir_to_light,
            light_color: sc.light.light_color,
            ambient_color: sc.light.ambient_color,
        },
        scene: FrameSceneInfo {
            render_mode: sc.render_mode,
            display_mode: sc.display_mode,
            scene_aabb: sc.scene_aabb,
            scene_extents: sc.scene_extents,
            indirect_count: sc.indirect_count,
            scene_clean: sc.scene_clean,
            model_only: sc.model_only,
            lod_pending: sc.lod_pending,
        },
        core_sets: FrameCoreSets {
            frame_uniform_set: Some(frame_set),
            bindless_set: Some(core.gpu.tables.descriptor_set()),
            instance_set: Some(core.scene.instance_table.frame_set(slot)),
            gbuffer_sampled_set: Some(gbuffer_set),
            cluster_set: Some(core.skin.cluster.gpu.clusters().frame_set(slot)),
            hiz_set,
            ray_scene_set: rt.ready_set,
        },
        core_targets: FrameCoreTargets {
            hdr_image: core.skin.post.gbuffer.targets().hdr_image(slot),
            hdr_view: core.skin.post.gbuffer.targets().hdr_view(slot),
            ldr_image,
            ldr_view,
            swapchain_image: target.image,
            swapchain_view: target.view,
            depth_image: core.gpu.frames.depth_image(slot),
            depth_view: core.gpu.frames.depth_view(slot),
            hiz_image,
            hiz_levels,
        },
    });
    core.aux
        .feature_host
        .seed_skin_outputs(SkinBlackboardOutputs {
            ibl_set: Some(core.skin.ibl.gpu.frame_set()),
            ibl_baked_this_frame: !sc.ibl_plan.is_empty(),
            shadow_set: Some(shadow_prepared.draw.set),
            shadow_mask_set: Some(shadow_prepared.draw.composite_mask_set),
            scgi_set: Some(skin.gi.scgi_set),
            gi_frame_summary: Some(skin.scgi_pack),
            outdoor_sky_openness: core.skin.gi.gpu.camera_sky_openness(),
            ssao_set: Some(skin.ssao_set),
            exposure_set: None,
            bloom_set: None,
        });
    core.aux
        .feature_host
        .prepare_all(&core.gpu.ctx)
        .or_fatal("独立通道托管器备料失败，渲染链无法继续")?;

    let debug_overlay = SegmentOutcome::from_active(
        debug_prepared.outline.is_some() || debug_prepared.lines.is_some() || ui.is_some(),
        "无叠层",
    );
    let outcomes = FrameOutcomes {
        trace_ibl_bake: !sc.ibl_plan.is_empty(),
        render_mode: sc.render_mode,
        rt_tlas: rt.tlas_outcome,
        rt_debug: rt.debug_outcome,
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
        ray_tracing: rt.draw,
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

/// 消费已就绪的光追场景集，备料皮肤 SSAO / GI / SSR 并写入主帧 UBO。
fn prepare_skin_lighting_and_frame_ubo(
    sc: &ScenePrepared,
    slot: usize,
    extent: vk::Extent2D,
    core: &mut FrameCoreInput<'_, '_>,
    rt: &RayTracingPrepared<'_>,
) -> Result<SkinLightingPrepared, BevyError> {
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
            ray_set: rt.ready_set,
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
    Ok(SkinLightingPrepared {
        ssao,
        ssao_set,
        gi,
        refl,
        scgi_pack,
    })
}
