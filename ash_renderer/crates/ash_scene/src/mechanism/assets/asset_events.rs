//! 将 mesh、image 与 material 事件转换为失效、引用行重挂、失败记账和回收记录。
//! 本系统在 PostUpdate 的账本对账后运行；flush 在 Last 消费这些记录。
//! mesh/image 的失效凭据在上传提交成功后清除；材质变化通过引用行重挂处理。
//! 坑：同身份资产移除后重新加入时，行可能已不脏；Added 必须重挂引用行，才能重新上传。
//! 失败记账先于事件复活，以固定同帧失败与复活的处理顺序。
//! BRP 在 RemoteLast 写入，消息下一帧可读，因此修改后最早下一帧重传。

use std::collections::{HashMap, HashSet};

use bevy::{
    asset::{AssetEvent, AssetLoadFailedEvent},
    ecs::system::SystemParam,
    image::Image,
    prelude::*,
};

use ash_macros::system;

use ash_common::material::AshMaterial;

use crate::mechanism::editing::{SceneTreeCache, TextureThumbnailCache};

use super::{instance_ledger::InstanceLedger, lod_groups::LodGroups};

/// 待换内容的 mesh/image 身份；flush 成功提交新内容后清除，失败时保留供重试。
/// 材质没有驻留内容，变化通过引用行重挂处理。
#[derive(Resource, Default)]
pub struct AssetInvalidations {
    meshes: HashSet<AssetId<Mesh>>,
    images: HashSet<AssetId<Image>>,
    /// 贴图每次收到 `Modified` 递增版本号，供后台烘焙池识别并丢弃旧内容产物。
    image_epochs: HashMap<AssetId<Image>, u64>,
}

impl AssetInvalidations {
    /// 该 mesh 身份是否待换内容（flush 去重判定的放行凭据）。
    #[must_use]
    pub fn mesh_pending(&self, id: AssetId<Mesh>) -> bool {
        self.meshes.contains(&id)
    }

    /// 该贴图身份是否待换内容（flush 去重判定的放行凭据）。
    #[must_use]
    pub fn image_pending(&self, id: AssetId<Image>) -> bool {
        self.images.contains(&id)
    }

    /// 该贴图的内容修改代数（未修改过返回 0）。
    #[must_use]
    pub fn image_epoch(&self, id: AssetId<Image>) -> u64 {
        self.image_epochs.get(&id).copied().unwrap_or(0)
    }

    /// 消费一个已换内容成功的 mesh 身份（flush 提交成功后调用；未成功的
    /// 身份保留，行保持脏标下帧重试）。
    pub fn consume_mesh(&mut self, id: AssetId<Mesh>) {
        self.meshes.remove(&id);
    }

    /// 消费一个已换内容成功的贴图身份（语义同 [`Self::consume_mesh`]）。
    pub fn consume_image(&mut self, id: AssetId<Image>) {
        self.images.remove(&id);
    }
}

/// 卸载回收计量：事件数与出账数分开报。
#[derive(Clone, Copy, Debug, Default)]
pub struct RecycleStats {
    /// mesh `Removed` 事件累计。
    pub removed_meshes_total: u64,
    /// 贴图 `Removed` 事件累计。
    pub removed_images_total: u64,
    /// `Unused` 事件累计（mesh+image+材质；只观察本宿主是否触发过）。
    pub unused_events_total: u64,
    /// flush 实际出账的驻留条目累计（mesh+image，幂等去重后）。
    pub resident_reclaimed_total: u64,
    /// flush 实际归还的描述符槽累计（排空后，纹理+采样器槽）。
    pub slots_reclaimed_total: u64,
}

/// 卸载回收账面：事件读侧记下的待回收 mesh/image 身份。flush_uploads
/// 开头消费（驻留条目出账 + 停尸房 + 槽待回收账 + 凭据/失败记录出清），下帧
/// 排空点才真正销毁/复用——旧内容多活一帧，无悬空。材质无驻留内容不进此账。
#[derive(Resource, Default)]
pub struct AssetRetirements {
    meshes: HashSet<AssetId<Mesh>>,
    images: HashSet<AssetId<Image>>,
    pub stats: RecycleStats,
}

impl AssetRetirements {
    /// 记一笔待回收 mesh 身份（幂等；计量按事件记，出账去重在 flush）。
    pub fn retire_mesh(&mut self, id: AssetId<Mesh>) {
        self.meshes.insert(id);
        self.stats.removed_meshes_total += 1;
    }

    /// 记一笔驻留管理器发起的 mesh 淘汰（非 `Removed` 事件，
    /// 不进事件累计——淘汰计数归 [`crate::ResidencyStats`]，账面
    /// 出账与停尸房复用与 [`Self::retire_mesh`] 完全同路）。
    pub fn eject_mesh(&mut self, id: AssetId<Mesh>) {
        self.meshes.insert(id);
    }

    /// 记一笔待回收贴图身份（语义同 [`Self::retire_mesh`]）。
    pub fn retire_image(&mut self, id: AssetId<Image>) {
        self.images.insert(id);
        self.stats.removed_images_total += 1;
    }

    /// 记一笔驻留管理器发起的贴图淘汰（非 `Removed` 事件，
    /// 不进事件累计；出账与停尸房复用与 [`Self::retire_image`] 完全同路）。
    pub fn eject_image(&mut self, id: AssetId<Image>) {
        self.images.insert(id);
    }

    /// `Unused` 事件计数（只观察不动作）。
    pub fn note_unused(&mut self) {
        self.stats.unused_events_total += 1;
    }

    /// 取走全部待回收 mesh 身份（flush 开头消费，账随取随清）。
    pub fn take_meshes(&mut self) -> Vec<AssetId<Mesh>> {
        self.meshes.drain().collect()
    }

    /// 取走全部待回收贴图身份（语义同 [`Self::take_meshes`]）。
    pub fn take_images(&mut self) -> Vec<AssetId<Image>> {
        self.images.drain().collect()
    }
}

/// 资产事件读侧插件：初始化 [`AssetInvalidations`] 与 [`AssetRetirements`]，
/// 把 [`propagate_asset_changes`] 挂 PostUpdate（账本对账之后、Last 上传之前）。
pub struct AshAssetEventPlugin;

impl Plugin for AshAssetEventPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AssetInvalidations>()
            .init_resource::<AssetRetirements>()
            .add_systems(
                PostUpdate,
                propagate_asset_changes.after(super::instance_ledger::update_ledger),
            );
    }
}

/// 三类资产的事件与加载失败事件 reader。
#[derive(SystemParam)]
struct AssetEventReaders<'w, 's> {
    mesh_events: MessageReader<'w, 's, AssetEvent<Mesh>>,
    material_events: MessageReader<'w, 's, AssetEvent<AshMaterial>>,
    image_events: MessageReader<'w, 's, AssetEvent<Image>>,
    mesh_failures: MessageReader<'w, 's, AssetLoadFailedEvent<Mesh>>,
    material_failures: MessageReader<'w, 's, AssetLoadFailedEvent<AshMaterial>>,
    image_failures: MessageReader<'w, 's, AssetLoadFailedEvent<Image>>,
}

/// 资产失效、卸载回收、就绪态与实例账本四项写侧资源。
#[derive(SystemParam)]
struct AssetEventState<'w> {
    invalidations: ResMut<'w, AssetInvalidations>,
    retirements: ResMut<'w, AssetRetirements>,
    readiness: ResMut<'w, super::asset_readiness::AssetReadiness>,
    ledger: ResMut<'w, InstanceLedger>,
}

/// 资产变更联动失效的可选读侧缓存资源。
#[derive(SystemParam)]
struct AssetEventCaches<'w> {
    tree_cache: Option<ResMut<'w, SceneTreeCache>>,
    thumb_cache: Option<ResMut<'w, TextureThumbnailCache>>,
}

/// 资产事件读侧入口：处理三类资产的新增、修改、卸载与加载失败，并同步标脏受影响的账本行与缓存。
#[system]
fn propagate_asset_changes(
    mut readers: AssetEventReaders,
    mut state: AssetEventState,
    std_materials: Res<Assets<AshMaterial>>,
    lod_groups: Option<Res<LodGroups>>,
    mut caches: AssetEventCaches,
) {
    let AssetEventReaders {
        ref mut mesh_events,
        ref mut material_events,
        ref mut image_events,
        ref mut mesh_failures,
        ref mut material_failures,
        ref mut image_failures,
    } = readers;
    let AssetEventState {
        ref mut invalidations,
        ref mut retirements,
        ref mut readiness,
        ref mut ledger,
    } = state;
    let AssetEventCaches {
        ref mut tree_cache,
        ref mut thumb_cache,
    } = caches;
    // 先记失败，再处理复活事件；每帧重置窗口计数。
    readiness.stats.failures_frame = 0;
    let mut failures = 0usize;
    for event in mesh_failures.read() {
        failures += 1;
        readiness.note_failure_mesh(event.id);
        warn!(
            "资产加载失败 mesh {:?}（{}），出重试队列不再重试",
            event.id, event.error
        );
    }
    for event in material_failures.read() {
        failures += 1;
        readiness.note_failure_material(event.id);
        warn!(
            "资产加载失败 材质 {:?}（{}），出重试队列不再重试",
            event.id, event.error
        );
    }
    for event in image_failures.read() {
        failures += 1;
        readiness.note_failure_image(event.id);
        warn!(
            "资产加载失败贴图 {:?}（{}），出重试队列不再重试",
            event.id, event.error
        );
    }
    if failures > 0 {
        debug!("资产失败读侧:本帧 {failures} 个身份进 failed 集，行是否出队由 flush 盘点决定");
    }
    let mut modified_count = 0usize;
    let mut invalidating_count = 0usize; // mesh+image 的 Modified（进失效集，计量口径）
    let mut ignored_count = 0usize;
    let mut mesh_active_events = 0usize;
    let mut material_active_events = 0usize;
    let mut image_active_events = 0usize;
    // 事件总数按"收到计"取消费前的 reader 剩余量（全部变体进总数）
    let asset_events_frame = mesh_events.len() + material_events.len() + image_events.len();
    let mut modified_materials: HashSet<AssetId<AshMaterial>> = HashSet::new();
    // 复活联动集（无条件参与）：failed 身份有新内容进场（修复后重载的 Added）或
    // 同身份重插（卸载后 `Assets::insert`）——出 failed 集 + 引用行重挂脏标。不联动
    // 则失败行（flush 已清脏标）永不重试、卸载重插的干净行新内容永不上传。
    let mut revived_meshes: HashSet<AssetId<Mesh>> = HashSet::new();
    let mut revived_images: HashSet<AssetId<Image>> = HashSet::new();

    for event in mesh_events.read() {
        match event {
            AssetEvent::Modified { id } => {
                mesh_active_events += 1;
                modified_count += 1;
                invalidating_count += 1;
                invalidations.meshes.insert(*id);
                readiness.revive_mesh(*id); // 复活前提：mutate 修数据重试放行
            }
            AssetEvent::Removed { id } => {
                mesh_active_events += 1;
                retirements.retire_mesh(*id);
                readiness.clear_failure_mesh(*id);
            }
            AssetEvent::Unused { id } => {
                retirements.note_unused();
                readiness.clear_failure_mesh(*id); // Unused 不出清则失败账只增
            }
            AssetEvent::Added { id } => {
                mesh_active_events += 1;
                readiness.revive_mesh(*id);
                revived_meshes.insert(*id); // 无条件参与重挂判定
            }
            AssetEvent::LoadedWithDependencies { .. } => ignored_count += 1,
        }
    }
    for event in material_events.read() {
        match event {
            AssetEvent::Modified { id } => {
                material_active_events += 1;
                modified_count += 1;
                readiness.revive_material(*id);
                modified_materials.insert(*id);
                if let Some(cache) = tree_cache.as_deref_mut() {
                    cache.mark_dirty();
                }
            }
            AssetEvent::Removed { id } => {
                material_active_events += 1;
                readiness.clear_failure_material(*id);
                if let Some(cache) = tree_cache.as_deref_mut() {
                    cache.mark_dirty();
                }
                // 材质离开容器后引用行不可绘，标记重估以移除缓存中的旧项。
                for entity in ledger.rows_with_material(*id) {
                    ledger.mark_assembly_stale(entity);
                }
            }
            AssetEvent::Unused { id } => {
                retirements.note_unused();
                readiness.clear_failure_material(*id); // 与 mesh 同口径
            }
            AssetEvent::Added { id } => {
                material_active_events += 1;
                readiness.revive_material(*id);
                modified_materials.insert(*id); // 材质复活也重挂引用行
                if let Some(cache) = tree_cache.as_deref_mut() {
                    cache.mark_dirty();
                }
            }
            AssetEvent::LoadedWithDependencies { .. } => ignored_count += 1,
        }
    }
    for event in image_events.read() {
        match event {
            AssetEvent::Modified { id } => {
                image_active_events += 1;
                modified_count += 1;
                invalidating_count += 1;
                invalidations.images.insert(*id);
                *invalidations.image_epochs.entry(*id).or_insert(0) += 1;
                readiness.revive_image(*id);
                if let Some(thumbs) = thumb_cache.as_deref_mut() {
                    thumbs.invalidate(*id);
                }
            }
            AssetEvent::Removed { id } => {
                image_active_events += 1;
                retirements.retire_image(*id);
                invalidations.image_epochs.remove(id);
                readiness.clear_failure_image(*id);
                if let Some(thumbs) = thumb_cache.as_deref_mut() {
                    thumbs.invalidate(*id);
                }
            }
            AssetEvent::Unused { id } => {
                retirements.note_unused();
                readiness.clear_failure_image(*id); // 与 mesh 同口径
            }
            AssetEvent::Added { id } => {
                image_active_events += 1;
                readiness.revive_image(*id);
                revived_images.insert(*id); // 与 mesh 同口径
                if let Some(thumbs) = thumb_cache.as_deref_mut() {
                    thumbs.invalidate(*id);
                }
            }
            AssetEvent::LoadedWithDependencies { .. } => ignored_count += 1,
        }
    }
    // 帧窗口统计先落账再谈早退：当帧字段每帧刷新，累计量只增，
    // 当前失效集规模（存量）另列
    {
        let stats = &mut ledger.stats;
        stats.asset_events = asset_events_frame;
        stats.mesh_asset_events = mesh_active_events;
        stats.material_asset_events = material_active_events;
        stats.image_asset_events = image_active_events;
        stats.asset_events_total += asset_events_frame as u64;
        stats.asset_dirty_rows = 0;
        stats.asset_invalidations_total += invalidating_count as u64;
        stats.asset_invalidations_current = invalidations.meshes.len() + invalidations.images.len();
    }
    if modified_count == 0
        && modified_materials.is_empty()
        && revived_meshes.is_empty()
        && revived_images.is_empty()
    {
        return; // 稳态零失效/复活事件（含纯 retirements）：早退，不付重扫账本的成本（帧统计已落）
    }

    // LOD 档位（level 1..3）发生失效或复活时，经 LodGroups::base_of 反查到基准身份并联动置脏。
    let mut affected_lod_bases: HashSet<AssetId<Mesh>> = HashSet::new();
    if let Some(lod_groups) = lod_groups.as_deref() {
        for &id in invalidations.meshes.iter().chain(revived_meshes.iter()) {
            if let Some(base) = lod_groups.base_of(id) {
                affected_lod_bases.insert(base);
            }
        }
    }

    // —— 失效联动：重扫账本行，引用了失效资产的行重挂脏标（flush 盘点后
    // 按失效凭据换内容）。材质参数变化画面自动生效（每帧 UBO 直读），重挂
    // 脏标只为贴图槽换指的重盘点；无谓的重传不会发生——flush 盘点按"查无
    // 或失效"判定，材质行重挂后若全部身份照旧驻留，就地清标零动作。
    let mut hit_rows: Vec<Entity> = Vec::new();
    for (entity, row) in ledger.rows() {
        let mesh_id = row.mesh.id();
        let mesh_hit = invalidations.mesh_pending(mesh_id)
            || revived_meshes.contains(&mesh_id)
            || affected_lod_bases.contains(&mesh_id);
        let material_hit = modified_materials.contains(&row.material.id());
        let image_hit = std_materials.get(&row.material).is_some_and(|m| {
            material_texture_slots(m)
                .any(|id| invalidations.image_pending(id) || revived_images.contains(&id))
        });
        if mesh_hit || material_hit || image_hit {
            hit_rows.push(entity);
        }
    }
    let requeued = hit_rows.len();
    for entity in hit_rows {
        ledger.mark_dirty(entity);
    }

    ledger.stats.asset_dirty_rows = requeued;
    debug!(
        "资产事件:Modified {modified_count} / 忽略 {ignored_count},失效凭据 mesh {} + 贴图 {},\
         关联重挂脏标 {requeued} 行;卸载待回收 mesh {} + 贴图 {},Unused 累计 {}",
        invalidations.meshes.len(),
        invalidations.images.len(),
        retirements.meshes.len(),
        retirements.images.len(),
        retirements.stats.unused_events_total,
    );
}

/// 材质五槽的句柄数组（单点真源，顺序与上传链 `SLOT_ROLES` 严格对齐：
/// baseColor / metallicRoughness / occlusion / normal / emissive）。
pub fn material_texture_handles(m: &AshMaterial) -> [&Option<Handle<Image>>; 5] {
    [
        &m.base_color_texture,
        &m.metallic_roughness_texture,
        &m.occlusion_texture,
        &m.normal_map_texture,
        &m.emissive_texture,
    ]
}

/// 材质五槽的资产身份迭代器（基于 [`material_texture_handles`]）。
pub fn material_texture_slots(
    m: &AshMaterial,
) -> impl Iterator<Item = AssetId<Image>> + '_ {
    material_texture_handles(m)
        .into_iter()
        .flatten()
        .map(Handle::id)
}
