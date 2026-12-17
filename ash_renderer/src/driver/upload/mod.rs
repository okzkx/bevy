//! 上传编排:消费 [`InstanceLedger`] 的**待盘点行**(新增/换柄的增量,非全量快照),
//! 把未驻留的 `Assets<Mesh>` 去重转换、未驻留的贴图经材质五槽去重建图,合成
//! **一个批次**送进 GPU(网格进池、贴图进 dedicated memory)。零裸 Vulkan 调用——
//! 资源操作全部走 [`crate::render`] 的 pool/uploader/images 出口。
//!
//! 时序:PostUpdate 账本对账 → Last:准备 + 上传提交 → 同帧图形提交(draw 挂 ticket
//! 信号量等待,见 render/frame/record.rs)。排序在 [`AshUploadPlugin`] 声明。
//!
//! 失败分流:资产未到货/转换拒绝 = 循环内逐项降级,就地 warn 下帧重试,不进错误通道;
//! 提前 return 的 Vulkan/账本失败 = `or_fatal`/`ok_or_fatal` 冒泡致命退出。提交失败不
//! 发布票据,池内 bump 游标随下次容量保证自然前移,不留指向未上传数据的账本行。
//!
//! 增量:发现侧只把"新增/换柄"的行放进脏集,静态场景脏集为空,零盘点零上传;已全驻留
//! 的行就地清标,空批不提交。资产身份跨行跨帧去重,只有驻留缓存查无才转换上传。未到货
//! 的行保持脏标下帧重试,记账在 [`AssetReadiness`](pending 身份 → 等待帧数);加载
//! 失败/转换拒绝进 failed 集不再重试,有失败腿且无 pending 腿的行出队。
//!
//! 贴图上传:staging 字节 → `vkCmdCopyBufferToImage`,前后置布局屏障在 uploader 图像段;
//! `ImageSampler::Default` 按 ImagePlugin 全局默认(linear)解析,格式角色以
//! `texture_descriptor.format` 的 Srgb 后缀为准,不二次推断。

use std::collections::{HashMap, HashSet};

use bevy::{
    app::OnAppExitSystems, asset::AssetId, ecs::system::SystemParam, image::Image,
    pbr::StandardMaterial, prelude::*,
};

use ash_macros::system;

use crate::{
    common::error_syntax::{OnceLog, ResultTierExt},
    driver::assets::{BakeError, BcnWorkOutcome, BcnWorkerPool},
    render::{
        instance_abi::OBJECT_RECORD_SIZE, BindlessTextureTable, Context, FramePool, ImageCache,
        InstanceTable, MeshPool, OverlayGpu, RayTracingGpu, Uploader,
    },
    scene::{
        AssetInvalidations, AssetReadiness, AssetRetirements, InstanceLedger, LodDemand, LodGroups,
        ResidencySet,
    },
};

mod batch;
mod blas;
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
                .after(ResidencySet)
                .before(crate::driver::draw_frame)
                .before(OnAppExitSystems),
        );
    }
}

/// 上传状态(跨帧 `Local`):warn 去重 + "增量链首次清账"一次性日志。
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
    /// 后台已产出、待主线程上传消费的 BCn 结果（按资产身份存 `(image_epoch, outcome)`）。
    ready_bcn: HashMap<AssetId<Image>, (u64, Result<BcnWorkOutcome, BakeError>)>,
    /// BLAS 排建待重算：本帧有 mesh 提交/回收或 LOD 组变化时置位，下一轮 flush 开头重扫。
    blas_dirty: bool,
    /// 上次重扫 BLAS 时的 LOD 组代数（档位到货/退场会改变"最粗已驻留变体"）。
    last_lod_generation: u64,
    /// BCn 路由计数（首次清账汇总日志读取：缓存命中 / 现烤 / RGBA8 直通）。
    bcn_cache_hits: usize,
    bcn_baked: usize,
    bcn_passthrough: usize,
    /// 上传批次累计计数（首次清账汇总日志读取）。
    batches_uploaded: usize,
    meshes_uploaded: usize,
    images_uploaded: usize,
    records_uploaded: usize,
    last_ticket: u64,
}

/// flush_uploads 的参数束(SystemParam):系统访问的全部资源。
#[derive(SystemParam)]
struct UploadData<'w> {
    meshes: Res<'w, Assets<Mesh>>,
    std_materials: Res<'w, Assets<StandardMaterial>>,
    image_assets: Res<'w, Assets<Image>>,
    /// 账本(独占:消费脏行、写上传计量)。
    ledger: ResMut<'w, InstanceLedger>,
    /// 资产失效凭据:换内容成功的身份在此销账,未成功的保留供行级重试。
    invalidations: ResMut<'w, AssetInvalidations>,
    /// 异步就绪账面:本系统独占写 pending 侧,失败读侧只写 failed 侧。
    readiness: ResMut<'w, AssetReadiness>,
    /// 卸载回收账面:事件读侧记下的待回收身份,本系统独占消费。
    retirements: ResMut<'w, AssetRetirements>,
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
}

/// 账本脏行 → 去重(mesh 直读 + 贴图经材质五槽)→ 转换/建图 → 容量保证 → 合批提交 →
/// 驻留登记。空批次(无新资产)不提交。
///
/// 提前 return 的失败一律 `or_fatal`/`ok_or_fatal` 冒泡,本系统只管控制流。
#[system]
fn flush_uploads(mut data: UploadData, mut state: Local<UploadState>) -> Result<(), BevyError> {
    // 已置位致命错误：同步/账本状态不可信，再提交上传只会给没人等的票据加活。
    if crate::common::error::fatal_pending() {
        return Ok(());
    }
    // LOD 组代数变化 = 锚档规则可能换变体（最粗已驻留），BLAS 归属要重扫
    let lod_generation = data.lod_groups.generation();
    if lod_generation != state.last_lod_generation {
        state.last_lod_generation = lod_generation;
        state.blas_dirty = true;
    }
    let (drained_slots, cleared_object_slots) = drain_graveyards(&mut data)?;
    if reclaim_retired(&mut data, drained_slots, &mut state) {
        state.blas_dirty = true;
    }
    // BLAS 排建重扫：上帧提交的资产已驻留、退役的已出账，是排建/换档的唯一时机
    if state.blas_dirty {
        reconcile_blas_builds(&mut data)?;
        state.blas_dirty = false;
    }
    // overlay 图集旧代:同样要等帧侧 + 上传票据。旧代的描述符槽已在整传帧交回表,由下一轮
    // drain_retired_slots 归还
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
    let mut scan = scan_dirty_rows(&mut data)?;
    // 退役槽的 48B 对象记录必须清零：对象表是"写一次"的，不清理的话全表扫描的自发光重建
    // （`emissive_build.wgsl` 每帧扫满 OBJECT_TABLE_CAPACITY 个槽）会把删掉/换绑掉的旧记录
    // 当活对象继续展开，GI 里留下幽灵光源。清零副本排在本帧新记录之前——同一槽同帧被复用
    // 时，命令缓冲里的写序保证最后落地的是新记录。
    if !cleared_object_slots.is_empty() {
        let mut staged: Vec<(u32, [u8; OBJECT_RECORD_SIZE as usize])> = cleared_object_slots
            .into_iter()
            .map(|slot| (slot, [0u8; OBJECT_RECORD_SIZE as usize]))
            .collect();
        staged.append(&mut scan.staged_records);
        scan.staged_records = staged;
    }
    let ready = prepare_assets(&mut data, &mut scan, &mut state);
    if ready.converted.is_empty() && ready.image_specs.is_empty() && scan.staged_records.is_empty()
    {
        // 空批不提交;pending 帧末对账照走,未到货的等待帧数照常累计
        data.readiness
            .reconcile(&ready.marked_meshes, &ready.marked_images);
    } else {
        upload_batch(&mut data, &scan, ready, &mut state)?;
    }
    // 脏集清空且账本非空 = 全部资产驻留,此后每帧盘点 0 行、上传 0B。放到 upload_batch
    // 之后（空批/非空批共同落点）：清空脏集的那帧可能同时提交对象记录批，汇总才不漏这批。
    if data.ledger.dirty_count() == 0 && !data.ledger.is_empty() {
        let (bcn_hits, bcn_baked, bcn_pass) = (
            state.bcn_cache_hits,
            state.bcn_baked,
            state.bcn_passthrough,
        );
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
                "[asset] 资产驻留就绪：网格 {} 份（顶点 {:.2} MiB / 索引 {:.2} MiB）、贴图 {} 张（设备 {:.2} MiB；BCn 缓存命中 {} / 现烤 {} / 直通 {}）、账本 {} 行",
                data.pool.resident_count(),
                recycle.resident_vertex_bytes as f64 / (1024.0 * 1024.0),
                recycle.resident_index_bytes as f64 / (1024.0 * 1024.0),
                data.image_cache.resident_count(),
                data.image_cache.resident_bytes() as f64 / (1024.0 * 1024.0),
                bcn_hits,
                bcn_baked,
                bcn_pass,
                data.ledger.len(),
            );
            info!(
                "[asset] 上传链汇总：批次 {batches}（mesh {meshes} / 贴图 {images} / 对象记录 {records}），staging 复用 {staging_reuse} 次、扩容 {staging_grow} 次，末批票据 #{last_ticket}",
            );
        });
    }
    Ok(())
}
