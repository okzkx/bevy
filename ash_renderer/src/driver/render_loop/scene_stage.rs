//! `draw_frame` 阶段 1 实现：DrawList 增量组装、视图/灯光/IBL/AABB/阴影与分簇 UBO，
//! 以及模型/材质/在场/LOD 四实例环写入。

use ash::vk;
use bevy::prelude::*;

use crate::{
    driver::{
        diagnostics::FrameStopwatch,
        drawlist::{self, DrawabilitySources, ParityDirty},
        view::{FrameLight, FrameView},
    },
    scene::InstanceLedger,
};

use super::frame_input::FrameInput;
use super::stage_state::{resolve_display_mode, ScenePrepared};

/// 执行阶段 1：组装 DrawList、写入阴影与分簇 UBO 以及本槽四实例环。
pub(super) fn run_scene_stage(
    input: &mut FrameInput,
    slot: usize,
    extent: vk::Extent2D,
    watch: &mut FrameStopwatch,
) -> Result<ScenePrepared, BevyError> {
    let sources = DrawabilitySources::new(
        &input.scene.pool,
        &input.scene.std_materials,
        &input.scene.lod_groups,
        input.scene.residency_settings.floor_anchor,
    );
    drawlist::assemble_update(&mut input.scene.ledger, sources);
    watch.assemble_done();
    input
        .scene
        .verify
        .verify_assembly(&input.scene.ledger, sources);

    // 静态/模型脏判据必须在 `ParityDirty::take` 清空脏集之前取样。
    let scene_clean =
        input.scene.ledger.is_quiescent() && !input.scene.ledger.parity_dirty_pending();
    let model_only = input.scene.ledger.model_only_change();
    let lod_pending = input.scene.ledger.parity_dirty_pending_lod();
    let dirty = ParityDirty::take(&mut input.scene.ledger, slot);
    let emissive_changed_slots = input.scene.ledger.model_dirty_slots(&dirty.model);

    let ledger: &InstanceLedger = &input.scene.ledger;
    let assembly = ledger.assembly_view();
    let indirect_count = assembly.slots.len() as u32;
    let pending_rows = ledger.len() - assembly.slots.len();
    input
        .logs
        .log_assembly_status(pending_rows, ledger.len(), assembly.alpha_override);
    watch.rings_dirty_log_done();

    let render_mode = *input.scene.render_mode;
    let display_mode = resolve_display_mode(render_mode, input.shadow.settings.debug_mode);
    let view = FrameView::from_camera(&input.scene.cameras, &mut input.logs);
    let light = FrameLight::gather(
        &input.scene.lights,
        &view,
        input.scene.ambient.as_deref(),
        render_mode,
        ledger.is_empty(),
        &mut input.logs,
    );
    watch.rings_view_light_done();

    let ibl_plan = input.ibl.prepare_plan(&input.scene.sky, &light, &view);
    watch.rings_ibl_done();

    let scene_aabb = input.scene_aabb_cache.get_or_update(
        ledger,
        &input.scene.pool,
        assembly.slots.len(),
        scene_clean,
    );
    watch.rings_aabb_done();

    let shadow_plan = input.shadow.prepare_ubo(super::prepare::ShadowUboArgs {
        ctx: &input.gpu.ctx,
        extent,
        slot,
        view: &view,
        light: &light,
        scene_aabb,
        scene_clean,
        count: indirect_count,
    })?;
    watch.rings_shadow_ubo_done();
    input.cluster.write_slot(slot, &view, extent)?;
    watch.rings_cluster_done();

    drawlist::write_model_ring(&mut input.scene.instance_table, ledger, &dirty.model, slot)?;
    let has_transparent_material = drawlist::write_material_ring(
        &mut input.scene.instance_table,
        &input.scene.std_materials,
        &input.scene.image_cache,
        assembly.materials,
        slot,
    )?;
    drawlist::write_presence_ring(
        &mut input.scene.instance_table,
        assembly.slots,
        slot,
        &mut input.presence_scratch,
    )?;
    let clear_lod_slots = drawlist::write_lod_table_ring(
        &mut input.scene.instance_table,
        ledger,
        &input.scene.pool,
        &input.scene.lod_groups,
        &dirty.lod,
        slot,
    )?;
    watch.rings_tables_done();

    Ok(ScenePrepared {
        view,
        light,
        render_mode,
        display_mode,
        ibl_plan,
        shadow_plan,
        scene_aabb,
        scene_extents: scene_aabb.map_or(Vec3::ZERO, |(mn, mx)| mx - mn),
        scene_clean,
        model_only,
        lod_pending,
        dirty_models: dirty.model,
        emissive_changed_slots,
        pending_rows,
        indirect_count,
        has_transparent_material,
        clear_lod_slots,
    })
}
