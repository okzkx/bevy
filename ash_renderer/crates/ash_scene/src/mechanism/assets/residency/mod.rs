//! 根据相机、预算与 LOD 需求请求或淘汰资产；请求和回收由既有上传与回收流程处理。
//! `residency_tick` 在 `Last`、flush 之前运行，使本 tick 的动作进入同帧上传账。
//!
//! 坑：
//! - 淘汰后需经过冷却期，否则预算边界会在淘汰与重请求间反复切换。
//! - 关闭管理器或切换保底锚时必须重挂受影响行；否则已淘汰的资产可能一直不再请求。
//! - 淘汰 LOD 档位时必须重挂引用行的 LOD 脏标，避免表中保留指向已回收区间的槽号。
//! - 基准档缺席时仍需以保底档计算期望档并检查全部需求档，否则高档无法回流。
//! - 预算为 0 表示不限制；淘汰只在对应预算非零时执行。
//! - 贴图淘汰要跳过本 tick 已置脏的行，避免同帧重传与淘汰互相拉扯。
//! - 冷却表未清空时不能走全静早退；冷却到期可能触发重新请求。

mod image_budget;
mod image_mip_demand;
mod lod_demand;
mod mip_streaming_stats;
mod planner;
mod residency_settings;
mod residency_stats;
mod upload_budget_settings;

use ash_macros::system;
use bevy::{
    camera::{Camera, Projection},
    ecs::system::SystemParam,
    prelude::*,
};

use ash_common::material::AshMaterial;

use ash_render_core::{frustum_planes, ImageCache, LodSettings, MeshPool, Swapchain};

use super::{
    asset_events::AssetRetirements, asset_readiness::AssetReadiness,
    instance_ledger::InstanceLedger, lod_groups::LodGroups,
};

use self::{
    image_budget::ImageBudgetPass,
    lod_demand::{EjectCooldown, TickGateKey},
    planner::{aggregate_groups, FullPass, LodView},
};

pub use self::{
    image_mip_demand::ImageMipDemand,
    lod_demand::{GapSnapshot, LodDemand},
    mip_streaming_stats::MipStreamingStats,
    residency_settings::{anchor_level, GapMode, ResidencySettings},
    residency_stats::ResidencyStats,
    upload_budget_settings::UploadBudgetSettings,
};

/// tick 使用的只读资源束。
#[derive(SystemParam)]
struct TickResources<'w> {
    settings: Res<'w, ResidencySettings>,
    pool: Res<'w, MeshPool>,
    image_cache: Res<'w, ImageCache>,
    lod_settings: Res<'w, LodSettings>,
    swapchain: Res<'w, Swapchain>,
    snapshot: Res<'w, GapSnapshot>,
    std_materials: Res<'w, Assets<AshMaterial>>,
    lod_groups: Res<'w, LodGroups>,
    readiness: Option<Res<'w, AssetReadiness>>,
}

/// tick 写入的可变状态资源束。
#[derive(SystemParam)]
struct TickState<'w> {
    stats: ResMut<'w, ResidencyStats>,
    cooldown: ResMut<'w, EjectCooldown>,
    ledger: ResMut<'w, InstanceLedger>,
    retirements: ResMut<'w, AssetRetirements>,
    lod_demand: ResMut<'w, LodDemand>,
    mip_demand: ResMut<'w, ImageMipDemand>,
}

/// tick 跨帧局部沿检测与早退门控历史。
#[derive(Default)]
struct TickHistory {
    prev_active: bool,
    prev_floor: bool,
    prev_cam_key: Option<TickGateKey>,
}

/// 驻留 tick 在 Last、flush 之前运行。管理器关闭时恢复全常驻；缺少唯一相机时不执行驻留决策。
#[system]
fn residency_tick(
    resources: TickResources,
    mut state: TickState,
    cameras: Query<(&Projection, &GlobalTransform), With<Camera>>,
    mut history: Local<TickHistory>,
) {
    let settings = &*resources.settings;
    let pool = &*resources.pool;
    let image_cache = &*resources.image_cache;
    let lod_settings = &*resources.lod_settings;
    let swapchain = &*resources.swapchain;
    let snapshot = &*resources.snapshot;
    let std_materials = &*resources.std_materials;
    let lod_groups = &*resources.lod_groups;

    state.stats.enabled = settings.enabled;
    state.stats.budget_mesh_bytes = settings.budget_mesh_bytes;
    state.stats.budget_image_bytes = settings.budget_image_bytes;
    state.stats.fine_grained = settings.fine_grained;
    state.stats.floor_anchor = settings.floor_anchor;
    state.stats.rows = state.ledger.len();
    state.stats.gap_mode = settings.gap_mode.as_str();

    // 保底锚切换会改变所有组的锚腿和需求位图，即使管理器关闭也要重挂全行。
    if history.prev_floor != settings.floor_anchor && !state.ledger.is_empty() {
        let count = mark_all_dirty(&mut state.ledger, true);
        info!(
            "保底锚切换为 {}：全行 {count} 行置脏 + LOD 脏（锚腿/需求位图换形）",
            settings.floor_anchor
        );
    }
    history.prev_floor = settings.floor_anchor;

    let recycle = pool.recycle_ledger();
    let used = recycle.resident_vertex_bytes + recycle.resident_index_bytes;
    state.stats.used_mesh_bytes = used;
    let used_image = image_cache.resident_bytes();
    state.stats.used_image_bytes = used_image;
    state.stats.resident_images = image_cache.resident_count();
    state.stats.resident_meshes = pool.resident_count();
    state.stats.cooling = state.cooldown.meshes.len() + state.cooldown.images.len();

    let active = settings.enabled
        && (settings.budget_mesh_bytes > 0 || settings.budget_image_bytes > 0)
        && !state.ledger.is_empty();
    if !active {
        if history.prev_active && !state.ledger.is_empty() {
            let count = mark_all_dirty(&mut state.ledger, false);
            info!("驻留管理器关闭：全行置脏 {count} 行（恢复全常驻基线，重传链逐帧消化）");
        }
        state.mip_demand.clear();
        history.prev_active = active;
        state.stats.requested = 0;
        state.stats.reset_tick_counters();
        state.stats.floor_groups_resident = 0;
        state.stats.over_budget = false;
        state.stats.over_budget_image = false;
        state.lod_demand.active = false;
        state.lod_demand.levels.clear();
        return;
    }

    let was_active = history.prev_active;
    history.prev_active = true;

    let view = cameras.single().ok().map(|(projection, global)| {
        (
            global.translation(),
            projection.get_clip_from_view() * global.affine().inverse(),
        )
    });
    let cam_key = view.map(|(_, view_proj)| TickGateKey {
        view_proj,
        extent: [swapchain.extent.width, swapchain.extent.height],
        threshold_bits: lod_settings.threshold_px.to_bits(),
        hysteresis_bits: lod_settings.hysteresis.to_bits(),
        budget_mesh_bytes: settings.budget_mesh_bytes,
        budget_image_bytes: settings.budget_image_bytes,
        used_mesh_bytes: used,
        used_image_bytes: used_image,
        request_radius_bits: settings.request_radius.to_bits(),
        fine_grained: settings.fine_grained,
        floor_anchor: settings.floor_anchor,
        gap_mode: settings.gap_mode,
        transform_updates_total: state.ledger.stats.transform_updates_total,
        removed_rows_total: state.ledger.stats.removed_rows_total,
        lod_generation: lod_groups.generation(),
    });
    let gap_quiet = settings.gap_mode == GapMode::Off || !snapshot.has_gaps();
    if was_active
        && history.prev_cam_key.is_some()
        && history.prev_cam_key == cam_key
        && state.ledger.dirty_count() == 0
        && gap_quiet
        && state.cooldown.meshes.is_empty()
        && state.cooldown.images.is_empty()
    {
        state.stats.requested = 0;
        state.stats.reset_tick_counters();
        return;
    }
    history.prev_cam_key = cam_key;
    state.stats.reset_tick_counters();
    state.stats.floor_groups_resident = 0;
    state.lod_demand.active = settings.floor_anchor;
    state.lod_demand.levels.clear();

    let Some((cam_pos, view_proj)) = view else {
        return;
    };
    let groups = aggregate_groups(&state.ledger, pool, cam_pos, &frustum_planes(&view_proj));
    state.cooldown.tick();
    let screen = [
        swapchain.extent.width as f32,
        swapchain.extent.height as f32,
    ];
    let mut pass = FullPass {
        settings,
        pool,
        lod_groups,
        readiness: resources.readiness.as_deref(),
        stats: &mut state.stats,
        cooldown: &mut state.cooldown,
        ledger: &mut state.ledger,
        retirements: &mut state.retirements,
    };
    let gap_by_base = pass.collect_gaps(snapshot);
    let gap_rows = pass.gap_request_rows(&groups, &gap_by_base);
    let mut request_rows = pass.radius_request_rows(&groups);
    pass.eject_meshes_over_budget(&groups, used);
    let lod_view = LodView {
        view_proj: &view_proj,
        screen,
        threshold_px: lod_settings.threshold_px,
    };
    pass.lod_pass(
        &groups,
        &gap_by_base,
        &lod_view,
        &mut state.lod_demand,
        &mut request_rows,
    );
    let requested_rows = pass.commit_requests(request_rows, &gap_rows);
    let mut image_budget = ImageBudgetPass {
        settings,
        stats: &mut state.stats,
        cooldown: &mut state.cooldown,
        ledger: &mut state.ledger,
        retirements: &mut state.retirements,
        mip_demand: &mut state.mip_demand,
    };
    image_budget.run(
        image_cache,
        std_materials,
        resources.readiness.as_deref(),
        cam_pos,
        &requested_rows,
        used_image,
    );
}

/// 全行置脏（`with_lod` 时一并重挂 LOD 脏标），返回置脏行数。
fn mark_all_dirty(ledger: &mut InstanceLedger, with_lod: bool) -> usize {
    let entities: Vec<Entity> = ledger.rows().map(|(e, _)| e).collect();
    for e in &entities {
        ledger.mark_dirty(*e);
        if with_lod {
            ledger.mark_lod_dirty(*e);
        }
    }
    entities.len()
}

/// 驻留 tick 的系统集（Last）：上传编排排在它之后，动作进同一帧上传账。
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResidencySet;

/// 初始化驻留设置与读数，并在 Last、上传编排之前运行驻留 tick。默认不筛选上传盘点。
pub struct AshResidencyPlugin;

impl Plugin for AshResidencyPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ResidencySettings>()
            .init_resource::<ResidencyStats>()
            .init_resource::<UploadBudgetSettings>()
            .init_resource::<MipStreamingStats>()
            .init_resource::<ImageMipDemand>()
            .init_resource::<EjectCooldown>()
            .init_resource::<LodDemand>()
            .init_resource::<GapSnapshot>()
            .add_systems(
                Last,
                residency_tick
                    .in_set(ResidencySet)
                    .run_if(resource_exists::<MeshPool>)
                    .run_if(resource_exists::<ImageCache>)
                    .run_if(resource_exists::<InstanceLedger>)
                    .run_if(resource_exists::<LodGroups>)
                    .run_if(resource_exists::<Assets<AshMaterial>>)
                    .run_if(resource_exists::<AssetRetirements>)
                    .run_if(resource_exists::<Swapchain>)
                    .run_if(resource_exists::<LodSettings>),
            );
    }
}
