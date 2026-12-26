use std::collections::{HashMap, HashSet};

use bevy::{asset::AssetId, ecs::error::BevyError, image::Image, prelude::*};

use crate::{
    common::error_syntax::{OptionTierExt, ResultTierExt},
    driver::assets::TextureRole,
    render::{
        instance_abi::{pack_object_record, OBJECT_RECORD_SIZE},
        MeshPool,
    },
    scene::{material_texture_handles, AssetInvalidations, AssetReadiness, InstanceRow},
};

use super::UploadData;

/// mesh 腿三态:完成(驻留且无失效凭据)/失败(身份在 failed 集,不再重试)/待到货
/// (保持脏标跨帧重试,身份进本批)。持失效凭据的已驻留资产走换条目重传
/// (swap-on-commit,驻留不留空洞)。
#[derive(Clone, Copy, PartialEq, Eq)]
enum MeshLeg {
    Done,
    Failed,
    Pending,
}

impl MeshLeg {
    fn of(
        id: AssetId<Mesh>,
        pool: &MeshPool,
        invalidations: &AssetInvalidations,
        readiness: &AssetReadiness,
    ) -> Self {
        if pool.resident(id).is_some() && !invalidations.mesh_pending(id) {
            Self::Done
        } else if readiness.mesh_failed(id) {
            Self::Failed
        } else {
            Self::Pending
        }
    }
}

/// 一行的腿状态汇总:区分主网格/材质腿、非锚点 LOD 变体腿与贴图腿的 pending 状态；
/// 仅当全部腿不再 pending 且存在失败腿时清脏标出队。
#[derive(Default)]
struct RowLegs {
    mesh_or_mat_pending: bool,
    lod_variant_pending: bool,
    texture_pending: bool,
    failed: bool,
}

impl RowLegs {
    /// 任一腿是否仍在等待就绪。
    fn pending(&self) -> bool {
        self.mesh_or_mat_pending || self.lod_variant_pending || self.texture_pending
    }

    /// 记入一条 mesh 腿,返回"身份需进本批"(待到货)。
    fn tally(&mut self, leg: MeshLeg) -> bool {
        match leg {
            MeshLeg::Done => false,
            MeshLeg::Failed => {
                self.failed = true;
                false
            }
            MeshLeg::Pending => {
                self.mesh_or_mat_pending = true;
                true
            }
        }
    }
}

/// 脏行盘点的产物。
#[derive(Default)]
pub(super) struct RowScan {
    /// (身份, 柄, 是否换条目重传):第三位决定 commit 走登记还是替换。
    pub(super) fresh_meshes: Vec<(AssetId<Mesh>, Handle<Mesh>, bool)>,
    pub(super) fresh_images: Vec<(AssetId<Image>, Handle<Image>, bool)>,
    /// 本次盘点登记的贴图角色（材质五槽点时顺带，同图多角色取优先者）。
    pub(super) image_roles: HashMap<AssetId<Image>, TextureRole>,
    /// 本次盘点中每个 mesh / 贴图离相机的最近距离（用于近处优先分帧上传）。
    pub(super) mesh_min_dist: HashMap<AssetId<Mesh>, f32>,
    pub(super) image_min_dist: HashMap<AssetId<Image>, f32>,
    /// 待写对象记录:(实例槽, 记录),排批时并入 staging。
    pub(super) staged_records: Vec<(u32, [u8; OBJECT_RECORD_SIZE as usize])>,
    /// 统一 mesh 身份去重集（锚腿、LOD 变体腿、基准高档腿共用，避免同一资产重复入批）。
    mesh_seen: HashSet<AssetId<Mesh>>,
    img_seen: HashSet<AssetId<Image>>,
    pub(super) materials_pending: usize,
    /// 失败腿出队的行数(防僵尸重试;mesh 未驻留时 DrawList 本就暂缓该行,失败贴图用
    /// fallback 白图照画)。
    pub(super) failed_settled_rows: usize,
}

impl RowScan {
    /// 跨腿统一去重入队 mesh（锚/LOD 变体/基准高档共用 `mesh_seen`），并记录最近距离。
    fn enqueue_mesh(&mut self, id: AssetId<Mesh>, handle: Handle<Mesh>, replace: bool, dist: f32) {
        self.mesh_min_dist
            .entry(id)
            .and_modify(|d| *d = d.min(dist))
            .or_insert(dist);
        if self.mesh_seen.insert(id) {
            self.fresh_meshes.push((id, handle, replace));
        }
    }
}

/// 脏行盘点(上传清单 = 账本脏行):每行查各腿资产的驻留状态,未驻留或持失效凭据的
/// 身份进本批并按离相机由近到远排序;全部腿完成的行就地清标,有 pending 腿的保持脏标重试。
pub(super) fn scan_dirty_rows(
    data: &mut UploadData,
    cam_pos: Option<Vec3>,
) -> Result<RowScan, BevyError> {
    let mut scan = RowScan::default();
    let mut settled_rows: Vec<Entity> = Vec::new();
    let mut mesh_pending_rows = 0usize;
    let dirty_entities: Vec<Entity> = data.ledger.dirty_entities().collect();
    for entity in dirty_entities {
        // 被盘点的行可绘输入本帧可能翻面,标记组装重估(draw_frame 组装段消费)
        data.ledger.mark_assembly_stale(entity);
        let Some(row) = data.ledger.row(entity).cloned() else {
            // 行已清(同帧先摘后挂等时序):脏标一并清,不留悬空脏标
            settled_rows.push(entity);
            continue;
        };
        let dist = cam_pos.map_or(0.0, |cam| (row.model.w_axis.truncate() - cam).length());
        let mut legs = RowLegs::default();
        let (anchor_id, anchor_leg) = scan_mesh_legs(data, &row, dist, &mut legs, &mut scan);
        scan_texture_legs(data, &row, dist, &mut legs, &mut scan);
        if anchor_leg == MeshLeg::Done {
            ensure_object_record(data, entity, &row, anchor_id, &mut scan)?;
        }
        if legs.mesh_or_mat_pending {
            mesh_pending_rows += 1;
        }
        if !legs.pending() {
            settled_rows.push(entity);
            if legs.failed {
                scan.failed_settled_rows += 1;
            }
        }
    }
    // 按离相机由近到远排序，配合分帧预算让近处物体和贴图优先显形
    if cam_pos.is_some() {
        scan.fresh_meshes.sort_by(|a, b| {
            let da = scan.mesh_min_dist.get(&a.0).copied().unwrap_or(f32::INFINITY);
            let db = scan.mesh_min_dist.get(&b.0).copied().unwrap_or(f32::INFINITY);
            da.total_cmp(&db)
        });
        scan.fresh_images.sort_by(|a, b| {
            let da = scan.image_min_dist.get(&a.0).copied().unwrap_or(f32::INFINITY);
            let db = scan.image_min_dist.get(&b.0).copied().unwrap_or(f32::INFINITY);
            da.total_cmp(&db)
        });
    }
    // 清标不依赖后续步骤成败:行"全驻留"是账本事实,与提交无关
    for entity in settled_rows {
        data.ledger.clear_dirty(entity);
    }
    // 重试队列规模唯一写点:必须在空批早退之前,否则空批帧的该字段滞留上帧值
    data.ledger.stats.dirty_rows = data.ledger.dirty_count();
    data.ledger.stats.mesh_pending_dirty_rows = mesh_pending_rows;
    data.readiness
        .note_failed_rows_cleared(scan.failed_settled_rows);
    Ok(scan)
}

/// 盘点一行的 mesh 腿(锚 + LOD 档位 + 基准高档),返回 (锚身份, 锚腿状态)。
///
/// floor_anchor 过滤激活且行在登记组内 → 锚 = 保底档(最粗变体),对象记录的绘制参数
/// 取锚槽位(GPU 端 b7 全空时回退到它,即保底,shader 无需改动);基准降为按需高档。
/// 其余情况锚即基准。
fn scan_mesh_legs(
    data: &UploadData,
    row: &InstanceRow,
    dist: f32,
    legs: &mut RowLegs,
    scan: &mut RowScan,
) -> (AssetId<Mesh>, MeshLeg) {
    let UploadData {
        pool,
        invalidations,
        readiness,
        lod_groups,
        lod_demand,
        ..
    } = data;
    let mesh_id = row.mesh.id();
    let demand_bits = lod_demand
        .active
        .then(|| lod_demand.levels.get(&mesh_id).copied())
        .flatten();
    let (anchor_id, anchor_handle) = lod_groups.anchor_of(&row.mesh, lod_demand.active);
    let anchor_leg = MeshLeg::of(anchor_id, pool, invalidations, readiness);
    // LOD 档位不被实体直接引用,本扫描是它们唯一的上传触发点;失败档保持 0,消费端向
    // 更细档回退。异步未到货的档位重试由驻留管理器接管(见 lod_groups 模块文档)。
    // 坑:level 0 = 基准 mesh 必须跳过,它由锚腿或基准高档腿处理,重复入批会让 commit
    // 撞"同身份重复登记"。位图在账时只盘点点名的档位;位图缺席 = 全档盘点。
    for (level, handle) in lod_groups
        .levels_of(mesh_id)
        .map(|levels| levels.iter().enumerate().skip(1))
        .into_iter()
        .flatten()
    {
        let Some(handle) = handle else { continue };
        let level_id = handle.id();
        if level_id == anchor_id {
            continue; // 锚腿承担
        }
        if let Some(bits) = demand_bits
            && (bits >> level) & 1 == 0
        {
            continue; // 非需求档不盘点
        }
        // 完成档跳过；失败档不置 pending 防止死循环；待到货/被分帧预算顺延的档保持行脏标重试。
        if MeshLeg::of(level_id, pool, invalidations, readiness) == MeshLeg::Pending {
            legs.lod_variant_pending = true;
            scan.enqueue_mesh(
                level_id,
                handle.clone(),
                pool.resident(level_id).is_some(),
                dist,
            );
        }
    }
    if legs.tally(anchor_leg) {
        scan.enqueue_mesh(
            anchor_id,
            anchor_handle,
            pool.resident(anchor_id).is_some(),
            dist,
        );
    }
    // 基准高档腿:位图点名才进本批;未点名不算 pending(行可绘性由锚腿承载,期望档位
    // 变化时会重新置脏)
    if anchor_id != mesh_id
        && let Some(bits) = demand_bits
        && bits & 1 != 0
    {
        let base_leg = MeshLeg::of(mesh_id, pool, invalidations, readiness);
        if legs.tally(base_leg) {
            scan.enqueue_mesh(
                mesh_id,
                row.mesh.clone(),
                pool.resident(mesh_id).is_some(),
                dist,
            );
        }
    }
    (anchor_id, anchor_leg)
}

/// 盘点一行的贴图腿:material 柄 → 五槽解引用,未驻留或持失效凭据的身份进本批。材质
/// 未到货 = 行保持脏标下帧重试(材质已失败则记失败腿)。
fn scan_texture_legs(
    data: &UploadData,
    row: &InstanceRow,
    dist: f32,
    legs: &mut RowLegs,
    scan: &mut RowScan,
) {
    let UploadData {
        std_materials,
        invalidations,
        readiness,
        image_cache,
        ..
    } = data;
    match std_materials.get(&row.material) {
        Some(material) => {
            // 槽位角色随腿盘点登记：同图多角色取优先者（枚举顺序即优先级）
            const SLOT_ROLES: [TextureRole; 5] = [
                TextureRole::BaseColor,
                TextureRole::MetallicRoughness,
                TextureRole::Occlusion,
                TextureRole::Normal,
                TextureRole::Emissive,
            ];
            for (role, handle) in SLOT_ROLES
                .into_iter()
                .zip(material_texture_handles(material))
            {
                let Some(handle) = handle else { continue };
                scan.image_roles
                    .entry(handle.id())
                    .and_modify(|r| *r = (*r).min(role))
                    .or_insert(role);
                let id = handle.id();
                let had_old = image_cache.resident(id).is_some();
                if had_old && !invalidations.image_pending(id) {
                    continue; // 该腿完成
                }
                if readiness.image_failed(id) {
                    legs.failed = true;
                } else {
                    legs.texture_pending = true;
                    scan.image_min_dist
                        .entry(id)
                        .and_modify(|d| *d = d.min(dist))
                        .or_insert(dist);
                    if scan.img_seen.insert(id) {
                        scan.fresh_images.push((id, handle.clone(), had_old));
                    }
                }
            }
        }
        None => {
            if readiness.material_failed(row.material.id()) {
                legs.failed = true;
            } else {
                legs.mesh_or_mat_pending = true;
                scan.materials_pending += 1;
            }
        }
    }
}

/// 锚腿完成的行:记录身份 (锚身份, 内容票据, 材质身份) 变化时(首次驻留/换绑/换内容)
/// 走"新槽写 + 旧槽进停尸房"。
///
/// 坑:从不原地覆盖,在飞 draw 可能在读旧记录。材质内容不进记录:材质环每帧全量重写,
/// 材质槽索引跨帧稳定;材质缺/贴图 pending 都不拦记录。
fn ensure_object_record(
    data: &mut UploadData,
    entity: Entity,
    row: &InstanceRow,
    anchor_id: AssetId<Mesh>,
    scan: &mut RowScan,
) -> Result<(), BevyError> {
    let UploadData {
        ledger,
        instance_table,
        pool,
        ..
    } = data;
    // 腿判定刚确认驻留,取不到是状态矛盾
    let anchor_slot = pool
        .resident(anchor_id)
        .ok_or_fatal("锚腿判定完成后驻留条目消失,状态矛盾")?;
    let bound = (anchor_id, anchor_slot.ticket, row.material.id());
    if row.instance_slot.is_some() && row.bound == Some(bound) {
        return Ok(());
    }
    let mat_index = instance_table
        .ensure_material_slot(row.material.id())
        .or_fatal("材质槽分配失败,上传链无法继续")?;
    let slot = instance_table
        .alloc_object_slot()
        .or_fatal("对象表实例槽分配失败,上传链无法继续")?;
    if let Some(old) = ledger.set_instance_slot(entity, slot, bound) {
        instance_table.retire_object_slot(old);
    }
    let (aabb_min, aabb_max) = anchor_slot.local_aabb;
    scan.staged_records.push((
        slot,
        pack_object_record(
            anchor_slot.first_index(),
            anchor_slot.index_count,
            anchor_slot.vertex_base(),
            mat_index,
            aabb_min,
            aabb_max,
        ),
    ));
    // 新槽的模型与 LOD 表条目都按槽直址,要写进两个帧槽的环
    ledger.mark_model_dirty(entity);
    ledger.mark_lod_dirty(entity);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{RowLegs, RowScan};
    use bevy::prelude::*;

    #[test]
    fn lod_variant_pending_keeps_row_dirty_without_blocking_primary_mesh_gate() {
        let mut legs = RowLegs::default();
        assert!(!legs.pending());
        legs.lod_variant_pending = true;
        assert!(legs.pending(), "LOD 变体待上传时不得提前清行脏标");
        assert!(
            !legs.mesh_or_mat_pending,
            "非锚点 LOD 变体不得阻塞首帧几何完成门控"
        );
    }

    /// 同一 mesh 同时被某行作 LOD 变体与另一行作锚/基准引用时，只能入队一次。
    #[test]
    fn enqueue_mesh_deduplicates_across_all_legs() {
        let mut meshes = Assets::<Mesh>::default();
        let shared = meshes.add(Mesh::from(Sphere::new(0.5)));
        let other = meshes.add(Mesh::from(Sphere::new(0.25)));

        let mut scan = RowScan::default();
        scan.enqueue_mesh(shared.id(), shared.clone(), false, 1.0);
        scan.enqueue_mesh(shared.id(), shared.clone(), false, 2.0);
        scan.enqueue_mesh(other.id(), other.clone(), true, 0.5);
        scan.enqueue_mesh(shared.id(), shared.clone(), true, 3.0);

        assert_eq!(scan.fresh_meshes.len(), 2);
        assert_eq!(scan.fresh_meshes[0].0, shared.id());
        assert_eq!(scan.fresh_meshes[1].0, other.id());
    }
}
