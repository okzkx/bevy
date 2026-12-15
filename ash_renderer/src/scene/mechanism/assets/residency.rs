//! 根据相机、预算与 LOD 需求请求或淘汰资产；请求和回收由既有上传与回收流程处理。
//! residency_tick 在 Last、flush 之前运行，使本 tick 的动作进入同帧上传账。
//!
//! 坑：
//! - 淘汰后需经过冷却期，否则预算边界会在淘汰与重请求间反复切换。
//! - 关闭管理器或切换保底锚时必须重挂受影响行；否则已淘汰的资产可能一直不再请求。
//! - 淘汰 LOD 档位时必须重挂引用行的 LOD 脏标，避免表中保留指向已回收区间的槽号。
//! - 基准档缺席时仍需以保底档计算期望档并检查全部需求档，否则高档无法回流。
//! - 预算为 0 表示不限制；淘汰只在对应预算非零时执行。
//! - 贴图淘汰要跳过本 tick 已置脏的行，避免同帧重传与淘汰互相拉扯。
//! - 冷却表未清空时不能走全静早退；冷却到期可能触发重新请求。
//!
//! 驻留策略与验收见 `.agents/docs/开发步骤/6-高级剔除LOD与流送/` 下的流送专题。

use std::collections::{HashMap, HashSet};

use ash_macros::system;
use bevy::{
    camera::{Camera, Projection},
    ecs::system::SystemParam,
    pbr::StandardMaterial,
    prelude::*,
};

use crate::{
    render::{
        aabb_screen_rect, aabb_visible, conservative_world_aabb, frustum_planes, lod_raw_level,
        ImageCache, LodSettings, MeshPool, Swapchain, MAX_LOD_LEVELS,
    },
    scene::{InstanceLedger, LodGroups},
};

use super::asset_events::{material_texture_slots, AssetRetirements};

const LEVELS: usize = MAX_LOD_LEVELS as usize;
/// 保底档位（组尾档，即最粗变体）。
const FLOOR_LEVEL: usize = LEVELS - 1;

/// 可绘锚档位（纯函数）：`floor_anchor` 开且保底档（最粗变体）在账 →
/// 保底档位号（MAX-1）；否则 0（基准档）。DrawList 可绘判定 / flush 锚腿 /
/// tick 需求集三处共用同一档位选择——锚解析不漂移；组尾档缺席（登记不
/// 完整）与非组行锚退回基准。
#[must_use]
pub fn anchor_level(floor_anchor: bool, floor_present: bool) -> u32 {
    if floor_anchor && floor_present {
        MAX_LOD_LEVELS - 1
    } else {
        0
    }
}

/// 驻留管理器设置（BRP `residency_set` 写，residency_tick 读）。
#[derive(Resource)]
pub struct ResidencySettings {
    /// 管理器开关（false = 全常驻，不筛选上传盘点）。
    pub enabled: bool,
    /// mesh 驻留预算（字节；0 = 不设限）。
    pub budget_mesh_bytes: u64,
    /// 请求半径（世界单位）：引用行最近距离 ≤ 此值的身份必须驻留（尽力）。
    pub request_radius: f32,
    /// 淘汰冷却（帧）：刚淘汰的身份在冷却期内不被重请求（防预算边界 thrash）。
    pub eject_cooldown_frames: u32,
    /// 贴图驻留预算（字节；0 = 不设限）。
    pub budget_image_bytes: u64,
    /// 细粒度开关：true = LOD 档逐档驻留/淘汰（GPU 表内回退被真实驱动）；
    /// false = 整资产粒度（档位全驻留）。
    pub fine_grained: bool,
    /// 低保真保底锚：true = 可绘锚使用最粗变体，基准档按需；并启用逐档驻留。
    pub floor_anchor: bool,
    /// GPU 缺口请求模式：Off = CPU 预测独走；GpuOnly = CPU 期望档预测请求
    /// 让位（锚/缺口仍供需求）；Merged = 双源合并。
    pub gap_mode: GapMode,
}

/// GPU 缺口请求模式——见 [`ResidencySettings::gap_mode`]。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GapMode {
    /// 只按 CPU 预测请求。
    #[default]
    Off,
    /// GPU 缺口独走：CPU 期望档预测请求关闭，缺口 + 锚供需求。
    GpuOnly,
    /// 双源合并：CPU 预测与 GPU 缺口都进请求集。
    Merged,
}

impl GapMode {
    /// BRP/读数面的形态名。
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::GpuOnly => "gpu_only",
            Self::Merged => "merged",
        }
    }

    /// BRP 参数解析（字符串形态）。
    ///
    /// # Errors
    /// 未知形态名。
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "off" => Ok(Self::Off),
            "gpu_only" => Ok(Self::GpuOnly),
            "merged" => Ok(Self::Merged),
            other => Err(format!("未知 gap_mode {other}（off/gpu_only/merged）")),
        }
    }
}

impl Default for ResidencySettings {
    fn default() -> Self {
        Self {
            enabled: false, // 默认关：不改变既有全常驻语义（BRP/场景脚本显式开启）
            budget_mesh_bytes: 0,
            request_radius: 40.0,
            eject_cooldown_frames: 60,
            budget_image_bytes: 0,
            fine_grained: false,
            floor_anchor: false,
            gap_mode: GapMode::Off,
        }
    }
}

/// 驻留管理器读数（每 tick 刷新，BRP census/egui 读数口；只进计量，
/// 不进绘制路径）。
#[derive(Resource, Default, Clone)]
pub struct ResidencyStats {
    pub enabled: bool,
    /// mesh 驻留预算（0 = 不设限）。
    pub budget_mesh_bytes: u64,
    /// mesh 驻留实占（顶点+索引，recycle_ledger 现读）。
    pub used_mesh_bytes: u64,
    /// 驻留贴图张数。
    pub resident_images: usize,
    /// 驻留 mesh 身份数。
    pub resident_meshes: usize,
    /// 请求半径内的非驻留身份（= 请求中/待重传，冷却期外）。
    pub requested: usize,
    /// 冷却期内的身份（刚淘汰，防抖窗）。
    pub cooling: usize,
    /// 淘汰累计（身份个数）。
    pub ejected_total: u64,
    /// 请求触发累计（mark_dirty 的行次）。
    pub requested_rows_total: u64,
    /// 本 tick 淘汰数/请求行数（逐 tick 刷新）。
    pub ejected_last: usize,
    pub requested_rows_last: usize,
    /// 预算装不下请求半径内全部身份（淘汰已触及请求区，如实报出）。
    pub over_budget: bool,
    /// 账本行数（规模口径）。
    pub rows: usize,
    // —— 细粒度段（fine_grained 开时填充）——
    /// 贴图驻留预算（0 = 不设限）。
    pub budget_image_bytes: u64,
    /// 贴图驻留实占（resident_bytes 现读）。
    pub used_image_bytes: u64,
    /// 贴图超预算（候选耗尽仍超，如实报出）。
    pub over_budget_image: bool,
    /// 细粒度开关快照。
    pub fine_grained: bool,
    /// LOD 变体档驻留条数（level 1..3 的组×档条目）。
    pub lod_levels_resident: usize,
    /// LOD 变体档淘汰累计（条目数）。
    pub lod_levels_ejected_total: u64,
    /// 保底锚开关快照。
    pub floor_anchor: bool,
    /// 保底档驻留的组数（登记组中保底变体在池的组数）。
    pub floor_groups_resident: usize,
    // —— GPU 缺口请求段（gap_mode != Off 时填充）——
    /// 缺口模式快照（读数面字符串 = GapMode::as_str）。
    pub gap_mode: &'static str,
    /// 快照中非零缺口槽数（逐槽位图非零的槽，采样帧 = 两帧前）。
    pub gap_slots_last: usize,
    /// 缺口去重后的基准身份数（组级归并）。
    pub gap_assets_last: usize,
    /// 本 tick 缺口触发的置脏行数。
    pub gap_rows_last: usize,
    /// 缺口触发置脏行累计。
    pub gap_rows_total: u64,
    /// 陈旧缺口丢弃累计（槽已无对应行——快照两帧延迟内的行清账/槽回收）。
    pub gap_stale_total: u64,
}

impl ResidencyStats {
    /// 逐 tick 动作读数清零（请求行/淘汰/缺口的 `*_last` 字段）。`requested`
    /// 与 `floor_groups_resident` 不在此列：各早退路径语义不同，由调用方定。
    fn reset_tick_counters(&mut self) {
        self.requested_rows_last = 0;
        self.ejected_last = 0;
        self.gap_slots_last = 0;
        self.gap_assets_last = 0;
        self.gap_rows_last = 0;
    }
}

/// 需求档位图：residency_tick 在 Last 发布，flush 同帧盘点时消费。
/// 键缺席表示该组不过滤；管理器关闭时全常驻。
#[derive(Resource, Default)]
pub struct LodDemand {
    /// 过滤激活（floor_anchor ∧ 管理器 active）——false 时 levels 清空。
    pub active: bool,
    /// 基准身份 → 需求档位位图（bit L = level L 本帧需求；保底档位恒置位）。
    pub levels: HashMap<AssetId<Mesh>, u32>,
}

/// GPU 缺口快照：帧循环在 fence 纪律内读缺口标记环（本帧槽 = 两帧前
/// compute 输出）采样——residency_tick 与 BRP census 的读数源。tick 挂 Last
/// 在帧提交之后，直读环会与在飞 compute 写竞争，故采样收口在帧起（frame.rs）。
#[derive(Resource, Default)]
pub struct GapSnapshot {
    /// 采样覆盖的槽上界（= 采样帧的实例槽 bump bound）。
    pub bound: u32,
    /// 逐槽缺口位图（bit L = 该槽选中档 L 未驻留；索引 = 实例槽号）。
    pub bits: Vec<u32>,
}

impl GapSnapshot {
    /// 快照中是否存在非零缺口位图。
    #[must_use]
    pub fn has_gaps(&self) -> bool {
        self.bits.iter().any(|&b| b != 0)
    }
}

/// 缺口位图 → 请求身份集（纯函数）：逐置位档位映射到该组对应档位资产身份
///（level 0 = 基准；越界位忽略——环内容异常不放大）。调用方做驻留复核/
/// 冷却/裁决。
#[must_use]
fn gap_asset_ids(
    bits: u32,
    levels: &[Option<Handle<Mesh>>; LEVELS],
    base: AssetId<Mesh>,
) -> Vec<AssetId<Mesh>> {
    let mut out = Vec::new();
    for (level, handle) in levels.iter().enumerate() {
        if bits >> level & 1 == 0 {
            continue;
        }
        out.push(handle.as_ref().map_or(base, Handle::id));
    }
    out
}

/// 淘汰排序（纯函数）：视锥外（`in_frustum == false`）优先，同状态按距离由远到近。
fn sort_eviction_candidates<T>(candidates: &mut [(T, bool, f32, u64)]) {
    candidates.sort_by(|a, b| a.1.cmp(&b.1).then(b.2.total_cmp(&a.2)));
}

/// 逐档驻留与缺席判定（纯函数，同时服务 `lod_pass` 与单测）：
/// - `resident_variants`：level 1..LEVELS 中所有已驻留变体条数（不依赖 `needed`，细粒度关也如实计数）；
/// - `any_needed_ready`：是否存在 `needed[level] == true`、未驻留且不在冷却窗内的档位（涵盖 level 0..LEVELS）。
fn evaluate_lod_levels(
    needed: &[bool; LEVELS],
    group_levels: &[Option<Handle<Mesh>>; LEVELS],
    is_resident: impl Fn(AssetId<Mesh>) -> bool,
    is_cooling: impl Fn(AssetId<Mesh>) -> bool,
) -> (usize, bool) {
    let mut resident_variants = 0usize;
    let mut any_needed_ready = false;
    for (level, handle) in group_levels.iter().enumerate() {
        let Some(handle) = handle else {
            continue;
        };
        let level_id = handle.id();
        let resident = is_resident(level_id);
        if resident && level != 0 {
            resident_variants += 1;
        }
        if needed[level] && !resident && !is_cooling(level_id) {
            any_needed_ready = true;
        }
    }
    (resident_variants, any_needed_ready)
}

/// 缺口请求就绪判定（纯函数）：缺口点名的档位中是否存在未驻留且不在冷却窗内的身份。
fn has_ready_gap_asset(
    bits: u32,
    levels: &[Option<Handle<Mesh>>; LEVELS],
    base: AssetId<Mesh>,
    is_resident: impl Fn(AssetId<Mesh>) -> bool,
    is_cooling: impl Fn(AssetId<Mesh>) -> bool,
) -> bool {
    gap_asset_ids(bits, levels, base)
        .into_iter()
        .any(|id| !is_resident(id) && !is_cooling(id))
}

/// 全静早退的判定键：tick 输出的全部决定量——机位/投影（view_proj 一并覆盖
/// FOV/宽高比变化）、屏尺寸、LOD 判据、管理器预算/半径/开关、当前驻留字节、
/// 账本变换/删行累计与 LOD 组代际。浮点量按位比较（NaN 永不相等，非数参数不会早退）。
/// 键全同 ∧ 账本无脏 ∧ 缺口全零 ∧ 冷却为空 = 本 tick 输出与上 tick 逐字段相同。
#[derive(Clone, Debug, PartialEq)]
struct TickGateKey {
    view_proj: Mat4,
    extent: [u32; 2],
    threshold_bits: u32,
    hysteresis_bits: u32,
    budget_mesh_bytes: u64,
    budget_image_bytes: u64,
    used_mesh_bytes: u64,
    used_image_bytes: u64,
    request_radius_bits: u32,
    fine_grained: bool,
    floor_anchor: bool,
    gap_mode: GapMode,
    transform_updates_total: u64,
    removed_rows_total: u64,
    lod_generation: u64,
}

/// 按 mesh 与贴图身份分别记录剩余冷却帧数。
#[derive(Resource, Default)]
struct EjectCooldown {
    meshes: HashMap<AssetId<Mesh>, u32>,
    images: HashMap<AssetId<Image>, u32>,
}

impl EjectCooldown {
    /// 递减剩余帧数，并移除已到期的冷却项。
    fn tick(&mut self) {
        count_down(&mut self.meshes);
        count_down(&mut self.images);
    }
}

fn count_down<K>(frames_left: &mut HashMap<K, u32>) {
    frames_left.retain(|_, frames| {
        *frames = frames.saturating_sub(1);
        *frames > 0
    });
}

/// tick 使用的只读资源束。
#[derive(SystemParam)]
struct TickResources<'w> {
    pool: Res<'w, MeshPool>,
    image_cache: Res<'w, ImageCache>,
    lod_settings: Res<'w, LodSettings>,
    swapchain: Res<'w, Swapchain>,
    snapshot: Res<'w, GapSnapshot>,
}

/// 驻留 tick 在 Last、flush 之前运行。管理器关闭时恢复全常驻；缺少唯一相机时不执行驻留决策。
#[expect(
    clippy::too_many_arguments,
    reason = "bevy 系统的参数表即依赖注入清单（设置/读数/冷却/账本/回收账/相机），逐项声明是框架惯例"
)]
#[system]
fn residency_tick(
    settings: Res<ResidencySettings>,
    mut stats: ResMut<ResidencyStats>,
    mut cooldown: ResMut<EjectCooldown>,
    mut ledger: ResMut<InstanceLedger>,
    mut retirements: ResMut<AssetRetirements>,
    mut lod_demand: ResMut<LodDemand>,
    resources: TickResources,
    std_materials: Res<Assets<StandardMaterial>>,
    lod_groups: Res<LodGroups>,
    cameras: Query<(&Projection, &GlobalTransform), With<Camera>>,
    // 激活态下降沿检测：active→inactive 时全行置脏（见模块文档坑点）
    mut prev_active: Local<bool>,
    // 锚切换沿检测：floor_anchor 翻转 = 需求集与锚腿整体换形
    mut prev_floor: Local<bool>,
    // 全静早退的判定键历史：None = 无历史（首激活 tick 必全量）
    mut prev_cam_key: Local<Option<TickGateKey>>,
) {
    let TickResources {
        ref pool,
        ref image_cache,
        ref lod_settings,
        ref swapchain,
        ref snapshot,
    } = resources;
    stats.enabled = settings.enabled;
    stats.budget_mesh_bytes = settings.budget_mesh_bytes;
    stats.budget_image_bytes = settings.budget_image_bytes;
    stats.fine_grained = settings.fine_grained;
    stats.floor_anchor = settings.floor_anchor;
    stats.rows = ledger.len();
    stats.gap_mode = settings.gap_mode.as_str();
    // 保底锚切换会改变所有组的锚腿和需求位图，即使管理器关闭也要重挂全行。
    if *prev_floor != settings.floor_anchor && !ledger.is_empty() {
        let count = mark_all_dirty(&mut ledger, true);
        info!(
            "保底锚切换为 {}：全行 {count} 行置脏 + LOD 脏（锚腿/需求位图换形）",
            settings.floor_anchor
        );
    }
    *prev_floor = settings.floor_anchor;
    let recycle = pool.recycle_ledger();
    let used = recycle.resident_vertex_bytes + recycle.resident_index_bytes;
    stats.used_mesh_bytes = used;
    let used_image = image_cache.resident_bytes();
    stats.used_image_bytes = used_image;
    stats.resident_images = image_cache.resident_count();
    stats.resident_meshes = pool.resident_count();
    stats.cooling = cooldown.meshes.len() + cooldown.images.len();
    let active = settings.enabled
        && (settings.budget_mesh_bytes > 0 || settings.budget_image_bytes > 0)
        && !ledger.is_empty();
    if !active {
        if *prev_active && !ledger.is_empty() {
            // 激活→关闭的下降沿：恢复全常驻基线（容器内资产全部重驻留）
            let count = mark_all_dirty(&mut ledger, false);
            info!("驻留管理器关闭：全行置脏 {count} 行（恢复全常驻基线，重传链逐帧消化）");
        }
        *prev_active = active;
        stats.requested = 0;
        stats.reset_tick_counters();
        stats.floor_groups_resident = 0;
        stats.over_budget = false;
        stats.over_budget_image = false;
        // 管理器关闭时不筛选 flush 盘点，并清空需求位图。
        lod_demand.active = false;
        lod_demand.levels.clear();
        return; // 管理器关闭或场景为空时不执行驻留决策。
    }
    let was_active = *prev_active;
    *prev_active = true;
    // —— 全静早退（"输出不变才早退"）：tick 输出的全部决定输入（判定键）
    // 与上 tick 全同 ∧ 账本无脏 ∧ 缺口快照无新增 ∧ 冷却表空 → 全量段整段跳过，
    // 输出与全量路径逐字段相同（lod_demand 沿用上 tick 位图——输入全同则位图
    // 逐位相同）。冷却表非空禁止早退（见模块文档坑点）；首个激活 tick
    //（was_active=false 或判定键无历史）不早退——需求位图必须先发布一次。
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
        transform_updates_total: ledger.stats.transform_updates_total,
        removed_rows_total: ledger.stats.removed_rows_total,
        lod_generation: lod_groups.generation(),
    });
    let gap_quiet = settings.gap_mode == GapMode::Off || !snapshot.has_gaps();
    if was_active
        && prev_cam_key.is_some()
        && *prev_cam_key == cam_key
        && ledger.dirty_count() == 0
        && gap_quiet
        && cooldown.meshes.is_empty()
        && cooldown.images.is_empty()
    {
        stats.requested = 0;
        stats.reset_tick_counters();
        return; // 输入与账本均未变化，沿用上 tick 的读数和需求位图。
    }
    *prev_cam_key = cam_key;
    stats.reset_tick_counters();
    stats.floor_groups_resident = 0;
    // 激活帧：过滤激活态随 floor_anchor 走，位图逐组重算（LOD 档位段）
    lod_demand.active = settings.floor_anchor;
    lod_demand.levels.clear();
    let Some((cam_pos, view_proj)) = view else {
        return; // 相机缺席：场景装配问题，整帧让路不动作
    };
    let groups = aggregate_groups(&ledger, pool, cam_pos, &frustum_planes(&view_proj));
    cooldown.tick();
    let screen = [
        swapchain.extent.width as f32,
        swapchain.extent.height as f32,
    ];
    let mut pass = FullPass {
        settings: &settings,
        pool,
        lod_groups: &lod_groups,
        stats: &mut stats,
        cooldown: &mut cooldown,
        ledger: &mut ledger,
        retirements: &mut retirements,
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
        &mut lod_demand,
        &mut request_rows,
    );
    let requested_rows = pass.commit_requests(request_rows, &gap_rows);
    pass.image_pass(
        image_cache,
        &std_materials,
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

/// 身份聚合的一组：最近引用行距离、任一行视锥内、引用行清单、驻留态
///（pool.resident 同源）。
struct Group {
    min_dist: f32,
    in_frustum: bool,
    rows: Vec<Entity>,
    resident: bool,
}

/// mesh 身份 → 组。
type Groups = HashMap<AssetId<Mesh>, Group>;

/// 身份聚合（账本只读走访）：视锥判定只对已驻留身份做（未驻留无包围盒）。
fn aggregate_groups(
    ledger: &InstanceLedger,
    pool: &MeshPool,
    cam_pos: Vec3,
    planes: &[Vec4; 6],
) -> Groups {
    let mut groups: Groups = HashMap::new();
    for (entity, row) in ledger.rows() {
        let id = row.mesh.id();
        let dist = (row.model.w_axis.truncate() - cam_pos).length();
        let g = groups.entry(id).or_insert(Group {
            min_dist: f32::INFINITY,
            in_frustum: false,
            rows: Vec::new(),
            resident: pool.resident(id).is_some(),
        });
        g.min_dist = g.min_dist.min(dist);
        g.rows.push(entity);
        if !g.in_frustum
            && let Some(slot) = pool.resident(id)
        {
            let (wmin, wmax) =
                conservative_world_aabb(&row.model, slot.local_aabb.0, slot.local_aabb.1);
            g.in_frustum = aabb_visible(planes, wmin.into(), wmax.into());
        }
    }
    groups
}

/// LOD 选档的相机输入（期望档 CPU 参照，与 GPU 选档同 threshold 同 screen）。
struct LodView<'a> {
    view_proj: &'a Mat4,
    screen: [f32; 2],
    threshold_px: f32,
}

/// 全量 tick 的段间共享账：早退判定之后各段共用的设置/读源与写入目标。
struct FullPass<'a> {
    settings: &'a ResidencySettings,
    pool: &'a MeshPool,
    lod_groups: &'a LodGroups,
    stats: &'a mut ResidencyStats,
    cooldown: &'a mut EjectCooldown,
    ledger: &'a mut InstanceLedger,
    retirements: &'a mut AssetRetirements,
}

impl FullPass<'_> {
    /// GPU 缺口合并：快照（帧循环在 fence 纪律内采样，本帧槽 = 两帧前 compute
    /// 输出）逐槽位图经账本反查行，聚合到基准身份（同身份多实例去重 = 槽级
    /// 位图 + 组级归并）。快照两帧延迟内的行清账/槽回收 = 陈旧缺口如实计数丢弃。
    fn collect_gaps(&mut self, snapshot: &GapSnapshot) -> HashMap<AssetId<Mesh>, u32> {
        let mut gap_by_base: HashMap<AssetId<Mesh>, u32> = HashMap::new();
        if self.settings.gap_mode == GapMode::Off || snapshot.bits.is_empty() {
            return gap_by_base;
        }
        let mut slot_bases: HashMap<u32, AssetId<Mesh>> = HashMap::new();
        for (_entity, row) in self.ledger.rows() {
            if let Some(slot) = row.instance_slot {
                slot_bases.insert(slot, row.mesh.id());
            }
        }
        for (slot, bits) in snapshot.bits.iter().enumerate() {
            if *bits == 0 {
                continue;
            }
            self.stats.gap_slots_last += 1;
            let Some(&base) = slot_bases.get(&(slot as u32)) else {
                self.stats.gap_stale_total += 1;
                continue;
            };
            *gap_by_base.entry(base).or_insert(0u32) |= bits;
        }
        gap_by_base
    }

    /// 缺口请求裁决（CPU 拍板）：冷却窗仍适用（防抖）；请求半径不适用；逐档
    /// 复核驻留（两帧延迟内可能已到货），仍缺的组引用行进请求行集。
    fn gap_request_rows(
        &mut self,
        groups: &Groups,
        gap_by_base: &HashMap<AssetId<Mesh>, u32>,
    ) -> Vec<Entity> {
        let mut gap_rows: Vec<Entity> = Vec::new();
        for (base_id, bits) in gap_by_base {
            let Some(g) = groups.get(base_id) else {
                continue;
            };
            let Some(levels) = self.lod_groups.levels_of(*base_id) else {
                continue;
            };
            if has_ready_gap_asset(
                *bits,
                levels,
                *base_id,
                |id| self.pool.resident(id).is_some(),
                |id| self.cooldown.meshes.contains_key(&id),
            ) {
                self.stats.gap_assets_last += 1;
                gap_rows.extend(g.rows.iter().copied());
            }
        }
        gap_rows
    }

    /// 半径请求：非驻留 ∧ 半径内 ∧ 冷却已过 → 全部引用行进请求行集（与 LOD
    /// 档请求、缺口请求合流后统一置脏）。
    fn radius_request_rows(&mut self, groups: &Groups) -> Vec<Entity> {
        let mut request_rows: Vec<Entity> = Vec::new();
        let mut requested_ids = 0usize;
        for (id, g) in groups {
            if g.resident || g.min_dist > self.settings.request_radius {
                continue;
            }
            if self.cooldown.meshes.contains_key(id) {
                continue; // 冷却期：刚淘汰的身份不重请求（防抖窗）
            }
            // floor_anchor：组资产的供给归需求位图（基准 = 按需高档，按期望档进
            // 需求集；按半径整档请求会把最贵基准档无条件拉回——上传按需的反面）
            if self.settings.floor_anchor && self.lod_groups.levels_of(*id).is_some() {
                continue;
            }
            requested_ids += 1;
            request_rows.extend(g.rows.iter().copied());
        }
        self.stats.requested = requested_ids;
        self.stats.requested_rows_last = request_rows.len();
        request_rows
    }

    /// mesh 预算淘汰：used > 预算 → 视锥外优先、距离远优先逐个出账，直到
    /// ≤ 预算（或可淘汰者耗尽——over_budget 如实报出，不硬凑）。预算 0 = 不设限。
    fn eject_meshes_over_budget(&mut self, groups: &Groups, mut used: u64) {
        let budget = self.settings.budget_mesh_bytes;
        self.stats.over_budget = false;
        if budget > 0 && used > budget {
            let mut candidates: Vec<(AssetId<Mesh>, bool, f32, u64)> = groups
                .iter()
                .filter(|(_, g)| g.resident)
                .filter_map(|(id, g)| {
                    let slot = self.pool.resident(*id)?;
                    Some((*id, g.in_frustum, g.min_dist, slot.vertex.size + slot.index.size))
                })
                .collect();
            // 视锥外（false）优先于视锥内（true），同状态距离远的先淘汰。
            sort_eviction_candidates(&mut candidates);
            for (id, _in_frustum, _dist, bytes) in candidates {
                if used <= budget {
                    break;
                }
                // 与 LOD 档淘汰同一条不变式：表里保留指向已回收区间等于让 GPU 读
                // 别人的 mesh。floor_anchor 下基准档被淘汰后行仍可绘（画锚档），
                // 不重挂 LOD 脏标就永不自愈。
                if let Some(g) = groups.get(&id) {
                    for entity in &g.rows {
                        self.ledger.mark_lod_dirty(*entity);
                    }
                }
                // 出账进卸载回收账：flush 下帧开头出驻留条目 → 停尸房 → 排空后
                // 区间归还 free list；引用行此后不进 DrawList（mesh 未驻留），
                // 先撤引用再回收区间
                self.retirements.eject_mesh(id);
                self.cooldown
                    .meshes
                    .insert(id, self.settings.eject_cooldown_frames);
                used = used.saturating_sub(bytes);
                self.stats.ejected_total += 1;
                self.stats.ejected_last += 1;
            }
            self.stats.over_budget = used > budget;
        }
        self.stats.used_mesh_bytes = used;
    }

    /// LOD 档位段：逐组算需求集（锚 ∪ 期望档 ∪ 缺口档）→ 位图发布 → 需求档
    /// 缺席进请求行集 → 非需求档淘汰。档位驻留计数两面统一（细粒度关 = 档位
    /// 全驻留的读数也要如实）。
    fn lod_pass(
        &mut self,
        groups: &Groups,
        gap_by_base: &HashMap<AssetId<Mesh>, u32>,
        view: &LodView<'_>,
        lod_demand: &mut LodDemand,
        request_rows: &mut Vec<Entity>,
    ) {
        let (settings, pool, lod_groups) = (self.settings, self.pool, self.lod_groups);
        let fine = settings.fine_grained || settings.floor_anchor;
        let mut lod_levels_resident = 0usize;
        for (base_id, g) in groups {
            let Some(group_levels) = lod_groups.levels_of(*base_id) else {
                continue;
            }; // 非阶梯 mesh 无档位账
               // 保底锚启用时保底档为必需档；保底档未登记则退回基准档。
            let mut needed = [false; LEVELS];
            needed[anchor_level(settings.floor_anchor, group_levels[FLOOR_LEVEL].is_some())
                as usize] = true;
            // GpuOnly：CPU 期望档预测请求让位——期望档不进需求集
            if settings.gap_mode != GapMode::GpuOnly {
                self.mark_expected_levels(&mut needed, g, group_levels, view);
            }
            // 缺口归并：GPU 选档缺口并入需求集——位图发布与淘汰豁免都以 merged
            // 为准（CPU 拍板 = 接受缺口进需求）；merged[锚] 恒真（保底豁免保持）
            let gap_mask = gap_by_base.get(base_id).copied().unwrap_or(0u32);
            let mut merged = needed;
            for (level, merged_l) in merged.iter_mut().enumerate() {
                *merged_l |= gap_mask >> level & 1 == 1;
            }
            // 需求位图发布：缺口点名的档位由此获得上传通道；非锚且处于冷却窗的缺失档暂不置位，
            // 防止同行因其他原因置脏时顺带拉回刚淘汰的档位。
            if settings.floor_anchor {
                let anchor = anchor_level(true, group_levels[FLOOR_LEVEL].is_some()) as usize;
                let mut mask = 0u32;
                for (level, needed_l) in merged.iter().enumerate() {
                    if !*needed_l {
                        continue;
                    }
                    let cooling_missing = level != anchor
                        && group_levels[level].as_ref().is_some_and(|h| {
                            let id = h.id();
                            pool.resident(id).is_none() && self.cooldown.meshes.contains_key(&id)
                        });
                    if !cooling_missing {
                        mask |= 1 << level;
                    }
                }
                lod_demand.levels.insert(*base_id, mask);
            }
            // 保底驻留计数（与需求无关，只报账面事实）
            if let Some(handle) = &group_levels[FLOOR_LEVEL]
                && pool.resident(handle.id()).is_some()
            {
                self.stats.floor_groups_resident += 1;
            }
            // 全档驻留计数（不依赖 needed）+ 需求缺席且未在冷却窗的逐档请求判定
            let (resident_variants, any_needed_ready) = evaluate_lod_levels(
                &needed,
                group_levels,
                |id| pool.resident(id).is_some(),
                |id| self.cooldown.meshes.contains_key(&id),
            );
            lod_levels_resident += resident_variants;
            if fine
                && settings.gap_mode != GapMode::GpuOnly
                && any_needed_ready
                && g.min_dist <= settings.request_radius
            {
                request_rows.extend(g.rows.iter().copied());
            }
            if fine {
                self.eject_unneeded_levels(&merged, g, group_levels);
            }
        }
        self.stats.lod_levels_resident = lod_levels_resident;
    }

    /// 期望档位并集：组内每个引用行按投屏尺寸选档（needed 为按位或，与走访序
    /// 无关）。期望档优先取基准槽位包围盒；基准缺席退锚槽位——保底变体与基准
    /// 同源同界近似，跳过会让基准一旦淘汰就永远算不出期望档（高档永不回流）。
    fn mark_expected_levels(
        &self,
        needed: &mut [bool; LEVELS],
        g: &Group,
        group_levels: &[Option<Handle<Mesh>>; LEVELS],
        view: &LodView<'_>,
    ) {
        let pool = self.pool;
        for row in g.rows.iter().filter_map(|entity| self.ledger.row(*entity)) {
            let Some(slot) = pool.resident(row.mesh.id()).or_else(|| {
                group_levels[FLOOR_LEVEL]
                    .as_ref()
                    .and_then(|h| pool.resident(h.id()))
            }) else {
                continue;
            };
            if let Some((px_min, px_max, _)) = aabb_screen_rect(
                view.view_proj,
                &row.model,
                slot.local_aabb.0,
                slot.local_aabb.1,
                view.screen,
            ) {
                let size = (px_max.x - px_min.x).max(px_max.y - px_min.y);
                let raw = lod_raw_level(size, view.threshold_px, MAX_LOD_LEVELS);
                needed[raw as usize] = true;
            }
        }
    }

    /// 淘汰非需求档；淘汰后重挂引用行的 LOD 脏标，避免 GPU 表保留指向已回收区间的槽号。
    fn eject_unneeded_levels(
        &mut self,
        merged: &[bool; LEVELS],
        g: &Group,
        group_levels: &[Option<Handle<Mesh>>; LEVELS],
    ) {
        let eject_start = usize::from(!self.settings.floor_anchor);
        for (level, needed_l) in merged.iter().enumerate().skip(eject_start) {
            if *needed_l {
                continue;
            }
            let Some(handle) = &group_levels[level] else {
                continue;
            };
            let level_id = handle.id();
            if self.pool.resident(level_id).is_none() {
                continue;
            }
            if self.cooldown.meshes.contains_key(&level_id) {
                continue;
            }
            self.retirements.eject_mesh(level_id);
            self.cooldown
                .meshes
                .insert(level_id, self.settings.eject_cooldown_frames);
            self.stats.lod_levels_ejected_total += 1;
            for entity in &g.rows {
                self.ledger.mark_lod_dirty(*entity);
            }
        }
    }

    /// 请求行集落账：缺口请求行并入（缺口段已做冷却/驻留复核/组级去重），与
    /// CPU 预测请求同一条置脏通道。返回本 tick 已置脏的行集（贴图段排除用）。
    fn commit_requests(
        &mut self,
        mut request_rows: Vec<Entity>,
        gap_rows: &[Entity],
    ) -> HashSet<Entity> {
        request_rows.extend(gap_rows.iter().copied());
        self.stats.gap_rows_last = gap_rows.len();
        self.stats.gap_rows_total += gap_rows.len() as u64;
        for entity in &request_rows {
            self.ledger.mark_dirty(*entity);
        }
        self.stats.requested_rows_total += request_rows.len() as u64;
        request_rows.into_iter().collect()
    }

    /// 贴图预算段：超支按距离远优先淘汰整资产（eject_image 同一回收账）；
    /// 预算内则半径内缺席贴图请求（引用行置脏，材质五槽盘点重驻留）。
    fn image_pass(
        &mut self,
        image_cache: &ImageCache,
        std_materials: &Assets<StandardMaterial>,
        cam_pos: Vec3,
        requested_rows: &HashSet<Entity>,
        mut used_image: u64,
    ) {
        let settings = self.settings;
        let budget = settings.budget_image_bytes;
        self.stats.over_budget_image = false;
        self.stats.used_image_bytes = used_image;
        if budget == 0 {
            return;
        }
        let image_groups = image_groups(self.ledger, std_materials, cam_pos);
        let mut over_budget_image = false;
        let mut image_request: Vec<Entity> = Vec::new();
        if used_image > budget {
            let mut candidates: Vec<(AssetId<Image>, f32, u64)> = image_groups
                .iter()
                .filter_map(|(id, (dist, _))| {
                    let bytes = image_cache.image(*id).map(|g| g.alloc_bytes())?;
                    Some((*id, *dist, bytes))
                })
                .collect();
            candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
            for (id, _dist, bytes) in candidates {
                if used_image <= budget {
                    break;
                }
                if self.cooldown.images.contains_key(&id) {
                    continue;
                }
                // 本 tick 已置脏行的贴图跳过：材质腿同帧重传会让 eject 空转
                //（拉锯），排除后下一 tick 行稳定再淘汰
                if image_groups[&id]
                    .1
                    .iter()
                    .any(|r| requested_rows.contains(r))
                {
                    continue;
                }
                self.retirements.eject_image(id);
                self.cooldown
                    .images
                    .insert(id, settings.eject_cooldown_frames);
                used_image = used_image.saturating_sub(bytes);
                // 重驻留通道 = 预算内分支（冷却过期 ∧ 半径内 → 引用行置脏重传）
                //——eject 当帧不排队（同帧重传 = 自我拉锯，used 恒定全量）
            }
            over_budget_image = used_image > budget;
        } else {
            // 预算内：半径内缺席贴图照常请求（与 mesh 请求同拍）
            for (id, (dist, rows)) in &image_groups {
                if *dist <= settings.request_radius
                    && image_cache.resident(*id).is_none()
                    && !self.cooldown.images.contains_key(id)
                {
                    image_request.extend(rows.iter().copied());
                }
            }
        }
        for entity in &image_request {
            self.ledger.mark_dirty(*entity);
        }
        self.stats.over_budget_image = over_budget_image;
        self.stats.used_image_bytes = used_image;
    }
}

/// 贴图聚合：材质 → (最近引用行距离, 引用行) → 贴图 → (最近距离, 引用行)。
/// **包含未驻留贴图**：预算内分支靠这份聚合把"被淘汰且冷却已过"的贴图重新请求
/// （请求行置脏 → 材质五槽盘点重传）；淘汰分支自行按驻留过滤。
fn image_groups(
    ledger: &InstanceLedger,
    std_materials: &Assets<StandardMaterial>,
    cam_pos: Vec3,
) -> HashMap<AssetId<Image>, (f32, Vec<Entity>)> {
    let mut mat_dist: HashMap<AssetId<StandardMaterial>, (f32, Vec<Entity>)> = HashMap::new();
    for (entity, row) in ledger.rows() {
        let dist = (row.model.w_axis.truncate() - cam_pos).length();
        let e = mat_dist
            .entry(row.material.id())
            .or_insert((f32::INFINITY, Vec::new()));
        e.0 = e.0.min(dist);
        e.1.push(entity);
    }
    let mut image_groups: HashMap<AssetId<Image>, (f32, Vec<Entity>)> = HashMap::new();
    for (mat_id, (dist, rows)) in &mat_dist {
        let Some(material) = std_materials.get(*mat_id) else {
            continue;
        };
        for id in material_texture_slots(material) {
            let e = image_groups
                .entry(id)
                .or_insert((f32::INFINITY, Vec::new()));
            e.0 = e.0.min(*dist);
            e.1.extend(rows.iter().copied());
        }
    }
    image_groups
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
                    .run_if(resource_exists::<Assets<StandardMaterial>>)
                    .run_if(resource_exists::<AssetRetirements>)
                    .run_if(resource_exists::<Swapchain>)
                    .run_if(resource_exists::<LodSettings>),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::{
        anchor_level, evaluate_lod_levels, gap_asset_ids, has_ready_gap_asset,
        sort_eviction_candidates, GapMode, GapSnapshot, TickGateKey, LEVELS, MAX_LOD_LEVELS,
    };
    use bevy::prelude::*;

    fn sample_gate_key(gap_mode: GapMode) -> TickGateKey {
        TickGateKey {
            view_proj: bevy::math::Mat4::IDENTITY,
            extent: [1280, 720],
            threshold_bits: 64.0_f32.to_bits(),
            hysteresis_bits: 0.25_f32.to_bits(),
            budget_mesh_bytes: 1_000_000,
            budget_image_bytes: 0,
            used_mesh_bytes: 500_000,
            used_image_bytes: 0,
            request_radius_bits: 40.0_f32.to_bits(),
            fine_grained: true,
            floor_anchor: false,
            gap_mode,
            transform_updates_total: 0,
            removed_rows_total: 0,
            lod_generation: 0,
        }
    }

    /// 可绘锚档位（三处共用纯函数）：关闭 = 基准；开启 = 保底档（最粗变体）；
    /// 组尾档缺席（登记不完整）退回基准。
    #[test]
    fn anchor_level_resolution() {
        assert_eq!(anchor_level(false, true), 0, "锚关闭 = 基准档");
        assert_eq!(anchor_level(false, false), 0);
        assert_eq!(
            anchor_level(true, true),
            MAX_LOD_LEVELS - 1,
            "锚开启 = 保底档（最粗变体）"
        );
        assert_eq!(
            anchor_level(true, false),
            0,
            "尾档缺席退回基准（登记不完整）"
        );
    }

    /// 缺口位图 → 请求身份集（去重前）：逐置位档位映射资产身份（level 0 =
    /// 基准），零位图空集，越界位忽略（环内容异常不放大）。
    #[test]
    fn gap_asset_ids_unpack() {
        let mut meshes = Assets::<Mesh>::default();
        let sphere = || Sphere::new(0.5).mesh().ico(1).expect("细分上限内不失败");
        let handles: Vec<Handle<Mesh>> =
            (0..MAX_LOD_LEVELS).map(|_| meshes.add(sphere())).collect();
        let mut levels: [Option<Handle<Mesh>>; MAX_LOD_LEVELS as usize] = Default::default();
        for (i, h) in handles.iter().enumerate() {
            levels[i] = Some(h.clone());
        }
        let base = handles[0].id();
        assert!(
            gap_asset_ids(0, &levels, base).is_empty(),
            "零位图 = 无缺口"
        );
        let ids = gap_asset_ids(0b1001, &levels, base);
        assert_eq!(
            ids,
            vec![base, handles[3].id()],
            "bit0 与 bit3 → 基准与保底"
        );
        // 越界位忽略（bit 4.. 不在 MAX 内）
        let only_inrange = gap_asset_ids(u32::MAX, &levels, base);
        assert_eq!(only_inrange.len(), MAX_LOD_LEVELS as usize);
    }

    #[test]
    fn gap_modes_have_distinct_gate_keys() {
        assert!(sample_gate_key(GapMode::GpuOnly) != sample_gate_key(GapMode::Merged));
        assert!(sample_gate_key(GapMode::Off) != sample_gate_key(GapMode::GpuOnly));
    }

    /// S4-4：驻留字节、变换更新、删行与 LOD 组代际变化均必须打破全静早退门控。
    #[test]
    fn tick_gate_key_reacts_to_residency_ledger_and_lod_changes() {
        let base = sample_gate_key(GapMode::Off);
        assert_ne!(base, TickGateKey { used_mesh_bytes: base.used_mesh_bytes + 1, ..base.clone() });
        assert_ne!(base, TickGateKey { used_image_bytes: 128, ..base.clone() });
        assert_ne!(base, TickGateKey { transform_updates_total: 1, ..base.clone() });
        assert_ne!(base, TickGateKey { removed_rows_total: 1, ..base.clone() });
        assert_ne!(base, TickGateKey { lod_generation: 1, ..base.clone() });
    }

    /// S4-2：超预算淘汰必须视锥外优先于视锥内，同状态按距离由远到近。
    #[test]
    fn eviction_sort_prefers_off_frustum_then_farthest() {
        let mut items = vec![
            ("near_in", true, 5.0_f32, 100),
            ("far_in", true, 50.0, 100),
            ("near_out", false, 8.0, 100),
            ("far_out", false, 80.0, 100),
        ];
        sort_eviction_candidates(&mut items);
        let order: Vec<&str> = items.into_iter().map(|x| x.0).collect();
        assert_eq!(order, vec!["far_out", "near_out", "far_in", "near_in"]);
    }

    /// S4-3 & S4-4：LOD 1..3 逐档冷却阻止立即重请求，且 `lod_levels_resident` 不受 `needed` 过滤。
    #[test]
    fn lod_levels_respect_per_variant_cooldown_and_count_all_resident_variants() {
        let mut meshes = Assets::<Mesh>::default();
        let sphere = || Sphere::new(0.5).mesh().ico(1).expect("细分上限内不失败");
        let handles: Vec<Handle<Mesh>> = (0..LEVELS).map(|_| meshes.add(sphere())).collect();
        let mut levels: [Option<Handle<Mesh>>; LEVELS] = Default::default();
        for (i, h) in handles.iter().enumerate() {
            levels[i] = Some(h.clone());
        }
        let l0 = handles[0].id();
        let l1 = handles[1].id();
        let l2 = handles[2].id();
        let l3 = handles[3].id();

        // l0/l1/l3 驻留，l2 缺失且刚被淘汰（在冷却窗内），仅需 l0 与 l2
        let needed = [true, false, true, false];
        let (resident_variants, any_needed_ready) = evaluate_lod_levels(
            &needed,
            &levels,
            |id| id == l0 || id == l1 || id == l3,
            |id| id == l2,
        );
        // l1 与 l3 虽不在 needed，但都已驻留，必须计为 2
        assert_eq!(resident_variants, 2);
        // l2 在冷却窗内，不可绕过冷却重请求
        assert!(!any_needed_ready);
        // 缺口位图只点了冷却中的 l2，同样必须拦住
        assert!(!has_ready_gap_asset(
            1 << 2,
            &levels,
            l0,
            |id| id == l0 || id == l1 || id == l3,
            |id| id == l2,
        ));

        // 冷却到期后：立即允许重请求
        let (_, ready_after_cooldown) = evaluate_lod_levels(
            &needed,
            &levels,
            |id| id == l0 || id == l1 || id == l3,
            |_| false,
        );
        assert!(ready_after_cooldown);
        assert!(has_ready_gap_asset(
            1 << 2,
            &levels,
            l0,
            |id| id == l0 || id == l1 || id == l3,
            |_| false,
        ));
    }

    #[test]
    fn gap_snapshot_has_gaps_detects_nonzero_slot() {
        let mut snap = GapSnapshot::default();
        assert!(!snap.has_gaps());
        snap.bits = vec![0, 0, 0];
        assert!(!snap.has_gaps());
        snap.bits[2] = 0b10;
        assert!(snap.has_gaps());
    }

    /// GapMode 字符串往返与默认（BRP 通道的解析纪律：未知形态报错不猜）。
    #[test]
    fn gap_mode_parse_roundtrip() {
        assert_eq!(GapMode::default(), GapMode::Off);
        for mode in [GapMode::Off, GapMode::GpuOnly, GapMode::Merged] {
            assert_eq!(GapMode::parse(mode.as_str()), Ok(mode));
        }
        assert!(GapMode::parse("wat").is_err());
    }
}
