//! `draw_frame` 功能备料阶段：按数据依赖顺序备齐基础核心录制束与统一通道托管器（直接借用
//! [`FrameCoreInput`]，零中间上下文结构体倒手，且零引用任何具体特性/扩展类型）：
//! 1. 先执行基础光追 [`prepare_ray_tracing`]，确保 `ready_set` 在首帧与缩窗后即刻就绪；
//! 2. 填充标准帧资源板 `FrameBlackboard`，驱动托管器按依赖序完成全部 5 个核心特性通道
//!    （`Ibl → Shadow → Gi → Ssao → Reflection`）备料，并回填主帧 352B UBO；
//! 3. 备齐可见性/缺口/透明/分簇/调试叠层/UI 与基础后处理呈现出口，向黑板公布曝光与泛光集，
//!    最后完成全部扩展通道备料与队列排序锁定。

use ash::vk;
use bevy::prelude::*;

use crate::{
    common::error_syntax::{OptionTierExt, ResultTierExt},
    driver::{
        diagnostics::FrameStopwatch,
        streaming::sample_gaps,
        view::{write_frame_ubo, FrameUboWriteArgs},
    },
    render::{
        FrameBlackboardInit, FrameCameraInfo, FrameCoreSets, FrameCoreTargets, FrameSceneInfo,
        FrameSunInfo, FrameTimingInfo, SegmentOutcome, TlasDirtyHint, MAX_FRAMES_IN_FLIGHT,
    },
};

use super::frame_input::{FrameCoreInput, PassFrame, RayTracingInput};
use super::prepare::{
    create_overlay_draw, prepare_debug_draw, prepare_ray_tracing, prepare_visibility,
    transparent_draw, DebugDrawFrameArgs, RayTracingFrameArgs, TransparentInput,
};
use super::stage_state::{
    build_visibility_ring_ops, FrameOutcomes, PreparedFeatures, ScenePrepared,
};

/// 备齐本帧全部功能录制束（基础光追 → 帧资源板与全部特性 → 主帧 UBO → 基础可见性/透明/后链 → 扩展）。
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
    // 1. 基础光追 TLAS 与 `RAY_SCENE_SET_DESC` 先就绪（早于 GI 与 RT 阴影消费 `ready_set`）。
    let mask_alpha_test = core.aux.feature_host.wants_rt_mask_alpha_test();
    let rt = prepare_ray_tracing(
        ray_tracing,
        &core.gpu.ctx,
        &core.gpu.frames,
        &mut core.scene.instance_table,
        RayTracingFrameArgs {
            ledger: &core.scene.ledger,
            pool: &core.scene.pool,
            lod_groups: &core.scene.lod_groups,
            floor_anchor: core.scene.lod_demand.active,
            dirty_models: &sc.dirty_models,
            dirty_hint: TlasDirtyHint {
                scene_clean: sc.geometry_clean,
                model_only: sc.model_only,
                lod_pending: sc.lod_pending,
                mask_alpha_test,
            },
            slot,
            instance_count: sc.indirect_count,
            extent,
        },
    )?;

    // 2. 填充标准帧资源板（零每帧堆分配），一次驱动全部 5 个核心特性通道备料（IBL→Shadow→GI→SSAO→SSR）。
    let frame_set = core.gpu.frame_uniform_table.frame_set(slot);
    let gbuffer_set = core.shading.post.gbuffer.sampled_set(slot);
    let target = core.gpu.swapchain.target(swapchain_index);
    let (ldr_view, ldr_image, ldr_extent) = core.shading.post.gpu.ldr_target(slot);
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
    let clusters = core.shading.cluster.gpu.clusters();
    core.aux.feature_host.begin_frame(FrameBlackboardInit {
        timing: FrameTimingInfo {
            slot,
            extent,
            time_secs: core.shading.post.time.elapsed_secs(),
            dt_secs: core.shading.post.time.delta_secs(),
        },
        camera,
        sun: FrameSunInfo {
            dir_to_light: sc.light.dir_to_light,
            light_color: sc.light.light_color,
            ambient_color: sc.light.ambient_color,
            sky_uniform: [
                core.scene.sky.uniform_radiance[0],
                core.scene.sky.uniform_radiance[1],
                core.scene.sky.uniform_radiance[2],
                if core.scene.sky.uniform_enabled {
                    1.0
                } else {
                    0.0
                },
            ],
        },
        scene: FrameSceneInfo {
            render_mode: sc.render_mode,
            display_mode: sc.render_mode,
            scene_aabb: sc.scene_aabb,
            scene_extents: sc.scene_extents,
            indirect_count: sc.indirect_count,
            scene_clean: sc.scene_clean,
            geometry_clean: sc.geometry_clean,
            shadow_scene_clean: sc.shadow_scene_clean,
            emissive_scene_clean: sc.emissive_scene_clean,
            streaming_active: sc.streaming_active,
            volume_aabb_ready: sc.volume_aabb_ready,
            model_only: sc.model_only,
            lod_pending: sc.lod_pending,
            outdoor_factor: core.shading.post.tod.outdoor_factor,
        },
        core_sets: FrameCoreSets {
            frame_uniform_set: Some(frame_set),
            bindless_set: Some(core.gpu.tables.descriptor_set()),
            instance_set: Some(core.scene.instance_table.frame_set(slot)),
            gbuffer_sampled_set: Some(gbuffer_set),
            cluster_set: Some(clusters.frame_set(slot)),
            hiz_set,
            ray_scene_set: rt.ready_set,
        },
        core_targets: FrameCoreTargets {
            hdr_image: core.shading.post.gbuffer.targets().hdr_image(slot),
            hdr_view: core.shading.post.gbuffer.targets().hdr_view(slot),
            ldr_image,
            ldr_view,
            ldr_extent,
            swapchain_image: target.image,
            swapchain_view: target.view,
            depth_image: core.gpu.frames.depth_image(slot),
            depth_view: core.gpu.frames.depth_view(slot),
            hiz_image,
            hiz_levels,
            mesh_vertex_buffer: core.scene.pool.vertex_buffer(),
            mesh_index_buffer: core.scene.pool.index_buffer(),
        },
    });
    core.aux.feature_host.blackboard_mut().set_active_lights(
        clusters.light_dirty_writes_total(),
        clusters
            .active_light_slots()
            .into_iter()
            .filter_map(|s| clusters.light_record(s)),
    );
    core.aux
        .feature_host
        .blackboard_mut()
        .set_dirty_model_slots(&sc.emissive_changed_slots);
    core.aux
        .feature_host
        .blackboard_mut()
        .set_dirty_model_bounds(&sc.dirty_model_bounds);

    core.aux
        .feature_host
        .prepare_features(&core.gpu.ctx)
        .or_fatal("特性独立通道备料失败，渲染链无法继续")?;

    // 3. 消费黑板发布的极简 IBL/SCGI/SSAO 摘要写入 352B 主帧 UBO（保持跨端布局零改动）。
    let (ibl_summary, scgi_pack, direct_ao_strength, display_mode) = {
        let bb = core.aux.feature_host.blackboard();
        let ibl_summary = bb
            .feature
            .ibl_frame_summary
            .ok_or_fatal("写主帧 UBO 缺少黑板 IBL 摘要，渲染链无法继续")?;
        let scgi_pack = bb
            .feature
            .gi_frame_summary
            .ok_or_fatal("写主帧 UBO 缺少黑板 GI 摘要，渲染链无法继续")?;
        (
            ibl_summary,
            scgi_pack,
            bb.feature.ssao_direct_strength,
            bb.scene.display_mode,
        )
    };
    write_frame_ubo(
        &mut core.gpu.frame_uniform_table,
        slot,
        FrameUboWriteArgs {
            view: &sc.view,
            light: &sc.light,
            render_mode: sc.render_mode,
            sky: &core.scene.sky,
            ibl_summary,
            direct_ao_strength,
            scgi: scgi_pack,
        },
    )?;

    // 4. 基础可见性/缺口/透明/分簇 + 调试叠层/UI + 基础零拷贝后处理呈现出口。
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
    let cluster_prepared = core.shading.cluster.gpu.prepare_cluster_build(sc.indirect_count);
    let entity_lookup = |light_slot: u32| core.shading.cluster.entity_for_slot(light_slot);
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
            lod_groups: &core.scene.lod_groups,
            std_materials: &core.scene.std_materials,
            directional_lights: &core.scene.lights,
            clusters: core.shading.cluster.gpu.clusters(),
            entity_for_light_slot: &entity_lookup,
            emissive_cache: &mut core.scratch.emissive_gizmo_cache,
        },
        &mut core.scratch.debug_line_scratch,
    )?;
    let post_prepared = core
        .shading
        .post
        .prepare(&core.gpu.ctx, slot, display_mode, sc.streaming_active)?;
    {
        let feature_out = &mut core.aux.feature_host.blackboard_mut().feature;
        feature_out.exposure_set = Some(post_prepared.draw.exposure_state_set());
        feature_out.bloom_set = Some(post_prepared.draw.bloom_params_set());
    }

    // 5. 备料全部扩展层通道并锁定本帧有序队列索引，再统一收口 CPU 备料计时。
    core.aux
        .feature_host
        .prepare_extensions(&core.gpu.ctx)
        .or_fatal("扩展独立通道备料失败，渲染链无法继续")?;
    core.aux.feature_host.finalize_queue();
    watch.rings_prepare_gi_done();

    let debug_overlay = SegmentOutcome::from_active(
        debug_prepared.outline.is_some() || debug_prepared.lines.is_some() || ui.is_some(),
        "无叠层",
    );
    let outcomes = FrameOutcomes {
        render_mode: sc.render_mode,
        rt_tlas: rt.tlas_outcome,
        rt_debug: rt.debug_outcome,
        frustum_cull: vis.frustum_cull.outcome,
        occlusion: vis.occlusion.outcome,
        lod: vis.lod.outcome,
        indirect: vis.indirect.outcome,
        cluster: cluster_prepared.outcome,
        transparent: transparent_prepared.outcome,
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
        cluster_build: cluster_prepared.draw,
        post: post_prepared,
        selection_outline: debug_prepared.outline,
        debug_lines: debug_prepared.lines,
        ui,
        outcomes,
        visible_among_live: vis.visible_among_live,
        want_diag_copy: vis.want_diag_copy,
        bound: pass_frame.bound,
    })
}
