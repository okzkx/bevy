//! `draw_frame` 阶段 1 实现：DrawList 增量组装、视图/灯光/AABB 与分簇 UBO，
//! 以及模型/材质/在场/LOD 四实例环写入。

use ash::vk;
use bevy::prelude::*;

use crate::{
    driver::{
        diagnostics::FrameStopwatch,
        drawlist::{self, DrawabilitySources, ParityDirty},
        view::{FrameLight, FrameView},
    },
    render::instance_abi::conservative_world_aabb,
    scene::{InstanceLedger, SceneResetEpoch},
};

use super::frame_input::FrameCoreInput;
use super::stage_state::ScenePrepared;

/// 执行阶段 1：组装 DrawList、写入分簇 UBO 以及本槽四实例环。
pub(super) fn run_scene_stage(
    core: &mut FrameCoreInput<'_, '_>,
    slot: usize,
    extent: vk::Extent2D,
    watch: &mut FrameStopwatch,
) -> Result<ScenePrepared, BevyError> {
    let reset_epoch = core
        .scene
        .scene_reset
        .as_deref()
        .map_or(0, SceneResetEpoch::epoch);
    if reset_epoch != *core.scratch.last_scene_reset_epoch {
        *core.scratch.last_scene_reset_epoch = reset_epoch;
        *core.scratch.exposure_reset_until_geometry = true;
        if !core.shading.post.exposure_settings.key_user_override {
            core.shading.post.exposure_settings.key = crate::render::DEFAULT_INDOOR_EXPOSURE_KEY;
        }
        core.scratch.scene_aabb_cache.invalidate();
        core.scratch.emissive_gizmo_cache.invalidate();
        core.shading.post.gpu.on_scene_unloaded();
        core.shading.post.auto_wb.reset();
        core.shading.post.tod.reset_outdoor();
        core.aux.feature_host.on_scene_unloaded_all();
        debug!(
            "[scene] 驱动侧消费场景复位代数 → {reset_epoch}：已失效包围盒/自发光缓存并复位曝光/AutoWB/TOD/阴影/SCGI"
        );
    }

    let sources = DrawabilitySources::new(
        &core.scene.pool,
        &core.scene.std_materials,
        &core.scene.lod_groups,
        core.scene.lod_demand.active,
    );
    drawlist::assemble_update(&mut core.scene.ledger, sources);
    watch.assemble_done();
    drawlist::verify_assembly(&mut core.scene.verify, &core.scene.ledger, sources);

    // 静态/模型脏判据必须在 `ParityDirty::take` 清空脏集之前取样。
    let parity_dirty = core.scene.ledger.parity_dirty_pending();
    let scene_clean = core.scene.ledger.is_quiescent()
        && !parity_dirty
        && core.scene.ledger.stats.frame_uploaded_textures == 0;
    let geometry_clean = core.scene.ledger.geometry_clean() && !parity_dirty;
    let shadow_scene_clean = core.scene.ledger.shadow_scene_clean() && !parity_dirty;
    let emissive_scene_clean = core.scene.ledger.emissive_scene_clean_for(|id| {
        core.scene.std_materials.get(id).is_none_or(|m| {
            m.emissive.red > 0.0
                || m.emissive.green > 0.0
                || m.emissive.blue > 0.0
                || m.emissive_texture.is_some()
        })
    });
    let model_only = core.scene.ledger.model_only_change();
    let lod_pending = core.scene.ledger.parity_dirty_pending_lod();
    let dirty = ParityDirty::take(&mut core.scene.ledger, slot);
    let emissive_changed_slots = core.scene.ledger.model_dirty_slots(&dirty.model);
    let dirty_model_bounds = collect_dirty_model_bounds(
        &core.scene.ledger,
        &core.scene.pool,
        &core.scene.lod_groups,
        &dirty.model,
        model_only && !lod_pending,
    );

    let ledger: &InstanceLedger = &core.scene.ledger;
    let assembly = ledger.assembly_view();
    let indirect_count = assembly.slots.len() as u32;
    let stream_prog = core.scene.stream_progress.as_deref();
    let streaming_active = stream_prog.is_some_and(|p| p.active);
    let stream_meshes_pending = stream_prog
        .is_some_and(|p| p.active && (p.meshes_ready + p.meshes_failed < p.meshes_total));
    let streaming_geometry_pending = stream_meshes_pending
        || ledger.assembly_pending() > 0
        || ledger.stats.mesh_pending_dirty_rows > 0;
    let stream_aabb = stream_prog.and_then(|p| p.scene_aabb);
    let volume_aabb_ready = (stream_aabb.is_some() && indirect_count > 0)
        || (!streaming_geometry_pending && geometry_clean);
    if *core.scratch.exposure_reset_until_geometry {
        if indirect_count == 0 || streaming_geometry_pending {
            core.shading.post.gpu.on_scene_unloaded();
        } else {
            *core.scratch.exposure_reset_until_geometry = false;
        }
    }
    let pending_rows = ledger.len() - assembly.slots.len();
    core.scratch
        .logs
        .log_assembly_status(pending_rows, ledger.len(), assembly.alpha_override);
    watch.rings_dirty_log_done();

    let render_mode = *core.scene.render_mode;
    let view = FrameView::from_camera(&core.scene.cameras, &mut core.scratch.logs);
    let light = FrameLight::gather(
        &core.scene.lights,
        &view,
        core.scene.ambient.as_deref(),
        render_mode,
        ledger.is_empty(),
        &mut core.scratch.logs,
    );
    watch.rings_view_light_done();
    watch.rings_ibl_done();

    let scene_aabb = core
        .scratch
        .scene_aabb_cache
        .get_or_update(crate::driver::view::SceneAabbUpdate {
            ledger,
            pool: &core.scene.pool,
            lod_groups: &core.scene.lod_groups,
            live_count: assembly.slots.len(),
            geometry_clean,
            stream_aabb,
            merge_stream_aabb: streaming_geometry_pending,
        });
    if !core.shading.post.exposure_settings.key_user_override
        && volume_aabb_ready
        && let Some((mn, mx)) = scene_aabb
    {
        let diagonal = (mx - mn).length();
        let target_key = if diagonal >= crate::render::DEFAULT_OUTDOOR_DIAGONAL_M {
            crate::render::DEFAULT_OUTDOOR_EXPOSURE_KEY
        } else {
            crate::render::DEFAULT_INDOOR_EXPOSURE_KEY
        };
        if (core.shading.post.exposure_settings.key - target_key).abs() > 1e-6 {
            core.shading.post.exposure_settings.key = target_key;
        }
    }
    watch.rings_aabb_done();
    watch.rings_shadow_ubo_done();
    core.shading.cluster.write_slot(slot, &view, extent)?;
    watch.rings_cluster_done();

    drawlist::write_model_ring(&mut core.scene.instance_table, ledger, &dirty.model, slot)?;
    let has_transparent_material = drawlist::write_material_ring(
        &mut core.scene.instance_table,
        &core.scene.std_materials,
        &core.scene.image_cache,
        assembly.materials,
        slot,
    )?;
    drawlist::write_presence_ring(
        &mut core.scene.instance_table,
        assembly.slots,
        slot,
        &mut core.scratch.presence_scratch,
    )?;
    let clear_lod_slots = drawlist::write_lod_table_ring(
        &mut core.scene.instance_table,
        ledger,
        &core.scene.pool,
        &core.scene.lod_groups,
        &dirty.lod,
        slot,
    )?;
    watch.rings_tables_done();

    Ok(ScenePrepared {
        view,
        light,
        render_mode,
        scene_aabb,
        scene_extents: scene_aabb.map_or(Vec3::ZERO, |(mn, mx)| mx - mn),
        scene_clean,
        geometry_clean,
        shadow_scene_clean,
        emissive_scene_clean,
        streaming_active,
        volume_aabb_ready,
        model_only,
        lod_pending,
        dirty_models: dirty.model,
        emissive_changed_slots,
        dirty_model_bounds,
        pending_rows,
        indirect_count,
        has_transparent_material,
        clear_lod_slots,
    })
}

/// 收集少量移动物体（≤ 12 实体）当前与移动前双态世界包围球（最多 24 球），供 GI 邻域温和回退。
fn collect_dirty_model_bounds(
    ledger: &InstanceLedger,
    pool: &crate::render::MeshPool,
    lod_groups: &crate::scene::LodGroups,
    dirty_models: &[Entity],
    enabled: bool,
) -> Vec<[f32; 4]> {
    if !enabled || dirty_models.is_empty() || dirty_models.len() > 12 {
        return Vec::new();
    }
    let sphere_of = |model: &Mat4, aabb: ([f32; 3], [f32; 3])| -> [f32; 4] {
        let (wmin, wmax) = conservative_world_aabb(model, aabb.0, aabb.1);
        let mn = Vec3::from_array(wmin);
        let mx = Vec3::from_array(wmax);
        let center = (mn + mx) * 0.5;
        let radius = (mx - mn).length() * 0.5;
        [center.x, center.y, center.z, radius]
    };
    let mut out = Vec::with_capacity(dirty_models.len() * 2);
    for &entity in dirty_models {
        let Some(row) = ledger.row(entity) else {
            continue;
        };
        if row.instance_slot.is_none() {
            continue;
        }
        let Some(mesh_slot) = drawlist::resident_mesh_slot(pool, lod_groups, row.mesh.id()) else {
            continue;
        };
        out.push(sphere_of(&row.model, mesh_slot.local_aabb));
        if row.prev_model != row.model {
            out.push(sphere_of(&row.prev_model, mesh_slot.local_aabb));
        }
    }
    out
}
