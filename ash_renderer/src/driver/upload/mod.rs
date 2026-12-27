//! 上传编排:消费 [`InstanceLedger`] 的**待盘点行**(新增/换柄的增量,非全量快照),
//! 把未驻留的 `Assets<Mesh>` 去重转换、未驻留的贴图经材质五槽去重建图,按每帧预算合成
//! **一个批次**送进 GPU(网格进池、贴图进 dedicated memory)，并驱动贴图渐进式 Mipmap
//! 流送（低清尾部先驻留保底，近处无缝换槽升至高清，超预算降级回低清不退白图）。
//!
//! 时序:PostUpdate 账本对账 → Last:驻留 tick → 上传准备与提交 → 同帧图形提交。

use std::collections::{HashMap, HashSet};

use bevy::{
    app::OnAppExitSystems,
    asset::AssetId,
    camera::Camera,
    ecs::system::SystemParam,
    image::{Image, ImageSamplerDescriptor},
    prelude::*,
};

use ash_macros::system;

use crate::{
    common::{error_syntax::{OnceLog, ResultTierExt}, material::AshMaterial},
    driver::assets::{BakeError, BcnWorkOutcome, BcnWorkerPool, TextureRole},
    render::{
        instance_abi::OBJECT_RECORD_SIZE, BindlessTextureTable, Context, FramePool, ImageCache,
        InstanceTable, MeshPool, OverlayGpu, RayTracingGpu, Uploader,
    },
    scene::{
        AssetInvalidations, AssetReadiness, AssetRetirements, ImageMipDemand, InstanceLedger,
        LodDemand, LodGroups, MipStreamingStats, ResidencySet, SceneResetEpoch,
        UploadBudgetSettings,
    },
};

mod batch;
mod blas;
mod mip_schedule;
mod prepare;
mod reclaim;
mod row_scan;

use self::{
    batch::upload_batch,
    blas::reconcile_blas_builds,
    prepare::prepare_assets,
    reclaim::{drain_graveyards, reclaim_retired},
    row_scan::scan_dirty_rows,
};

/// 上传编排插件:资源插入在 driver 的 Vulkan 初始化链完成(需要 Device),
/// 本插件只把 [`flush_uploads`] 系统挂进 `Last`:排在驻留 tick([`ResidencySet`])
/// 之后、draw_frame 之前("驻留动作进同帧上传账、先上传后画")。
pub struct AshUploadPlugin;

impl Plugin for AshUploadPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Last,
            flush_uploads
                .run_if(resource_exists::<MeshPool>)
                .run_if(resource_exists::<ImageCache>)
                .run_if(resource_exists::<BindlessTextureTable>)
                .run_if(resource_exists::<AssetInvalidations>)
                .run_if(resource_exists::<AssetReadiness>)
                .run_if(resource_exists::<AssetRetirements>)
                .run_if(resource_exists::<UploadBudgetSettings>)
                .run_if(resource_exists::<ImageMipDemand>)
                .run_if(resource_exists::<MipStreamingStats>)
                .after(ResidencySet)
                .before(crate::driver::draw_frame)
                .before(OnAppExitSystems),
        );
    }
}

/// 后台 BCn 线程池已完成、待主线程上传消费的单条结果。
pub(super) struct BcnReadyEntry {
    pub(super) image_epoch: u64,
    pub(super) cache_key: u64,
    pub(super) role: TextureRole,
    pub(super) outcome: Result<BcnWorkOutcome, BakeError>,
}

/// 已纳入 Mipmap 流送追踪的贴图元信息（用于后台 `FromCache` 升降级，不持有强柄以免阻塞资产卸载回收）。
#[derive(Clone)]
pub(super) struct BcnImageMeta {
    pub(super) cache_key: u64,
    pub(super) role: TextureRole,
    pub(super) sampler: ImageSamplerDescriptor,
    pub(super) tail_base_mip: u32,
    pub(super) image_epoch: u64,
}

/// 上传状态(跨帧 `Local`):warn 去重、后台 BCn 池、流送追踪账与一次性日志。
#[derive(Default)]
struct UploadState {
    /// 转换拒绝已 warn 过的 mesh 身份(一次一资产,不刷屏)。
    warned: HashSet<AssetId<Mesh>>,
    /// 规格映射拒绝已 warn 过的贴图身份(一次一资产,不刷屏)。
    warned_images: HashSet<AssetId<Image>>,
    /// "脏集首次清空且账本非空"报一次(稳态零盘点零上传的基准)。
    settled_logged: OnceLog,
    /// 后台 BCn 烘焙与磁盘缓存工作池（首次遇到压缩角色贴图时懒建；主线程零同步烘焙）。
    bcn_workers: Option<BcnWorkerPool>,
    /// 后台已产出、待主线程上传消费的 BCn 结果。
    ready_bcn: HashMap<AssetId<Image>, BcnReadyEntry>,
    /// 已驻留 BCn 贴图的流送元信息（缓存键、角色、采样器、尾部低清级）。
    bcn_meta: HashMap<AssetId<Image>, BcnImageMeta>,
    /// BLAS 排建待重算：本帧有 mesh 提交/回收、LOD 组变化、保底锚切换或对象记录换绑时置位。
    blas_dirty: bool,
    /// 上次重扫 BLAS 时的 LOD 组代数（档位到货/退场会改变 BLAS 选档结果）。
    last_lod_generation: u64,
    /// 上次重扫 BLAS 时的保底锚生效态（`LodDemand.active` 切换会改变已驻留 LOD 组的 BLAS 绑定档）。
    last_floor_anchor: bool,
    /// 上次消费的场景卸载复位代数（推进时取消后台 BCn 积压并清掉旧场过渡状态）。
    last_scene_reset_epoch: u64,
    /// BCn 路由计数（首次清账汇总日志读取：缓存命中 / 现烤）。
    bcn_cache_hits: usize,
    bcn_baked: usize,
    /// 上传批次累计计数（首次清账汇总日志读取）。
    batches_uploaded: usize,
    meshes_uploaded: usize,
    images_uploaded: usize,
    records_uploaded: usize,
    last_ticket: u64,
}

/// flush_uploads 的参数束(SystemParam):系统访问的全部资源。
#[derive(SystemParam)]
struct UploadData<'w, 's> {
    meshes: Res<'w, Assets<Mesh>>,
    std_materials: Res<'w, Assets<AshMaterial>>,
    image_assets: Res<'w, Assets<Image>>,
    /// 主相机位置（按离相机由近到远排序优先上传近处物体与贴图）。
    cameras: Query<'w, 's, &'static GlobalTransform, With<Camera>>,
    /// 账本(独占:消费脏行、写上传计量)。
    ledger: ResMut<'w, InstanceLedger>,
    /// 资产失效凭据:换内容成功的身份在此销账,未成功的保留供行级重试。
    invalidations: ResMut<'w, AssetInvalidations>,
    /// 异步就绪账面:本系统独占写 pending 侧,失败读侧只写 failed 侧。
    readiness: ResMut<'w, AssetReadiness>,
    /// 卸载回收账面:事件读侧记下的待回收身份,本系统独占消费。
    retirements: ResMut<'w, AssetRetirements>,
    /// 每帧上传预算与 Mip 流送参数（只读）。
    budget_settings: Res<'w, UploadBudgetSettings>,
    /// 驻留管理器写入的贴图降级锁定表（只读）。
    mip_demand: Res<'w, ImageMipDemand>,
    /// Mip 流送与分帧上传只读统计（本系统刷新）。
    mip_stats: ResMut<'w, MipStreamingStats>,
    /// GPU 常驻绘制数据:实例槽分配与记录换槽的写点独占本系统;环的写入在 draw_frame。
    instance_table: ResMut<'w, InstanceTable>,
    /// LOD 组登记处:档位盘点与到货反查。
    lod_groups: Res<'w, LodGroups>,
    /// 需求档位图:residency_tick 同帧发布(先于本系统),位图点名才盘点。
    lod_demand: Res<'w, LodDemand>,
    /// overlay GPU 包（含图集 graveyard）：并入本系统的统一排空点。
    overlay_gpu: Option<ResMut<'w, OverlayGpu>>,
    ctx: Res<'w, Context>,
    /// 帧槽:销毁前等"图形最后使用"经此接线。
    frames: Res<'w, FramePool>,
    pool: ResMut<'w, MeshPool>,
    image_cache: ResMut<'w, ImageCache>,
    tables: ResMut<'w, BindlessTextureTable>,
    uploader: ResMut<'w, Uploader>,
    /// 求交器（光线求交支持时存在）：BLAS 排建/排销毁/停尸房排空。
    ray: Option<ResMut<'w, RayTracingGpu>>,
    /// 场景卸载复位代数（存在且推进时立即取消后台 BCn 队列与清空旧过渡状态）。
    scene_reset: Option<Res<'w, SceneResetEpoch>>,
}

/// 账本脏行 → 按视距优先排序 → 按每帧预算转换/建图与 Mip 升降级 → 合批提交 → 驻留登记。
///
/// 提前 return 的失败一律 `or_fatal`/`ok_or_fatal` 冒泡,本系统只管控制流。
#[system]
fn flush_uploads(mut data: UploadData, mut state: Local<UploadState>) -> Result<(), BevyError> {
    if crate::common::error::fatal_pending() {
        return Ok(());
    }
    data.ledger.reset_frame_upload_stats();
    let reset_epoch = data
        .scene_reset
        .as_deref()
        .map_or(0, SceneResetEpoch::epoch);
    if reset_epoch != state.last_scene_reset_epoch {
        state.last_scene_reset_epoch = reset_epoch;
        if let Some(workers) = state.bcn_workers.as_mut() {
            let canceled = workers.cancel_all();
            if canceled > 0 {
                debug!(
                    "[upload] 场景复位代数 → {reset_epoch}：取消后台 BCn 积压任务 {canceled} 条"
                );
            }
        }
        state.ready_bcn.clear();
        state.bcn_meta.clear();
        state.warned.clear();
        state.warned_images.clear();
        state.settled_logged.reset();
        state.blas_dirty = true;
    }
    let lod_generation = data.lod_groups.generation();
    if lod_generation != state.last_lod_generation {
        state.last_lod_generation = lod_generation;
        state.blas_dirty = true;
    }
    let floor_anchor = data.lod_demand.active;
    if floor_anchor != state.last_floor_anchor {
        state.last_floor_anchor = floor_anchor;
        state.blas_dirty = true;
    }
    let (drained_slots, cleared_object_slots) = drain_graveyards(&mut data)?;
    if reclaim_retired(&mut data, drained_slots, &mut state) {
        state.blas_dirty = true;
    }
    {
        let UploadData {
            overlay_gpu,
            uploader,
            frames,
            ..
        } = &mut data;
        if let Some(overlay_gpu) = overlay_gpu {
            overlay_gpu
                .drain_graveyard(uploader, &mut || frames.wait_all_inflight())
                .or_fatal("图集待回收队列排空失败(双条件等待),上传链无法继续")?;
        }
    }
    let cam_pos = data.cameras.iter().next().map(GlobalTransform::translation);
    let mut scan = scan_dirty_rows(&mut data, cam_pos)?;
    // 对象记录首绑或换绑到已驻留的另一 LOD 变体时，即使无新网格上传也须立刻补建目标 BLAS。
    if !scan.staged_records.is_empty() {
        state.blas_dirty = true;
    }
    if !cleared_object_slots.is_empty() {
        let mut staged: Vec<(u32, [u8; OBJECT_RECORD_SIZE as usize])> = cleared_object_slots
            .into_iter()
            .map(|slot| (slot, [0u8; OBJECT_RECORD_SIZE as usize]))
            .collect();
        staged.append(&mut scan.staged_records);
        scan.staged_records = staged;
    }
    let ready = prepare_assets(&mut data, &mut scan, &mut state, cam_pos);
    let prep_ms = ready.prep_ms;
    let deferred = ready.deferred;
    let frame_meshes = ready.converted.len();
    let frame_images = ready.image_specs.len();
    let frame_bytes = if ready.converted.is_empty()
        && ready.image_specs.is_empty()
        && scan.staged_records.is_empty()
    {
        data.readiness
            .reconcile(&ready.marked_meshes, &ready.marked_images);
        0
    } else {
        upload_batch(&mut data, &scan, ready, &mut state)?
    };
    // 本帧新网格提交入池后同帧立刻排建 BLAS，消除新建筑首帧上屏但光追隐身漏天光的一帧闪烁。
    if state.blas_dirty {
        reconcile_blas_builds(&mut data)?;
        state.blas_dirty = false;
    }
    refresh_mip_stats(
        &mut data,
        &state,
        deferred,
        frame_meshes,
        frame_images,
        frame_bytes,
        prep_ms,
    );
    if data.ledger.dirty_count() == 0 && !data.ledger.is_empty() {
        let (bcn_hits, bcn_baked) = (state.bcn_cache_hits, state.bcn_baked);
        let (batches, meshes, images, records, last_ticket) = (
            state.batches_uploaded,
            state.meshes_uploaded,
            state.images_uploaded,
            state.records_uploaded,
            state.last_ticket,
        );
        state.settled_logged.log(|| {
            let recycle = data.pool.recycle_ledger();
            let (staging_reuse, staging_grow) = data.uploader.staging_stats();
            info!(
                "[load] 增量链首次清空：账本 {} 行全部资产驻留，脏集空——稳态帧零盘点零上传（作为增量判定基准）",
                data.ledger.len()
            );
            info!(
                "[asset] 资产驻留就绪：网格 {} 份（顶点 {:.2} MiB / 索引 {:.2} MiB）、贴图 {} 张（设备 {:.2} MiB；BCn 缓存命中 {} / 现烤 {}）、账本 {} 行",
                data.pool.resident_count(),
                recycle.resident_vertex_bytes as f64 / (1024.0 * 1024.0),
                recycle.resident_index_bytes as f64 / (1024.0 * 1024.0),
                data.image_cache.resident_count(),
                data.image_cache.resident_bytes() as f64 / (1024.0 * 1024.0),
                bcn_hits,
                bcn_baked,
                data.ledger.len(),
            );
            info!(
                "[asset] 上传链汇总：批次 {batches}（mesh {meshes} / 贴图 {images} / 对象记录 {records}），staging 复用 {staging_reuse} 次、扩容 {staging_grow} 次，末批票据 #{last_ticket}",
            );
        });
    }
    Ok(())
}

/// 刷新 Mipmap 流送与分帧上传只读统计快照。
fn refresh_mip_stats(
    data: &mut UploadData,
    state: &UploadState,
    deferred: bool,
    frame_meshes: usize,
    frame_images: usize,
    frame_bytes: u64,
    prep_ms: f32,
) {
    let mut tail_only = 0usize;
    let mut full_res = 0usize;
    let mut tail_bytes = 0u64;
    let mut full_bytes = 0u64;
    for (_id, gpu, info) in data.image_cache.iter_resident() {
        if info.resident_base_mip > 0 {
            tail_only += 1;
            tail_bytes = tail_bytes.saturating_add(gpu.alloc_bytes());
        } else {
            full_res += 1;
            full_bytes = full_bytes.saturating_add(gpu.alloc_bytes());
        }
    }
    let stats = &mut *data.mip_stats;
    stats.tracked_images = state.bcn_meta.len();
    stats.tail_only_images = tail_only;
    stats.full_res_images = full_res;
    stats.downgraded_images = data.mip_demand.pinned_count();
    stats.in_flight_bcn_jobs = state
        .bcn_workers
        .as_ref()
        .map_or(0, BcnWorkerPool::in_flight_count);
    stats.tail_bytes = tail_bytes;
    stats.full_bytes = full_bytes;
    if deferred {
        stats.deferred_frames_total += 1;
    }
    stats.last_frame_meshes = frame_meshes;
    stats.last_frame_images = frame_images;
    stats.last_frame_bytes = frame_bytes;
    stats.last_frame_ms = prep_ms;
}
