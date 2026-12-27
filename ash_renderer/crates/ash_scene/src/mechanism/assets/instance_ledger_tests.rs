//! `InstanceLedger` 增量组装缓存与材质引用计数契约单测。

use super::*;

struct Fixture {
    world: World,
    meshes: Assets<Mesh>,
    materials: Assets<AshMaterial>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            world: World::default(),
            meshes: Assets::<Mesh>::default(),
            materials: Assets::<AshMaterial>::default(),
        }
    }

    fn entities(&mut self, n: usize) -> Vec<Entity> {
        (0..n).map(|_| self.world.spawn_empty().id()).collect()
    }

    fn row(&mut self, mat: Handle<AshMaterial>, slot: Option<u32>) -> InstanceRow {
        InstanceRow {
            mesh: self.meshes.add(Mesh::from(Sphere::new(0.5))),
            material: mat,
            model: Mat4::IDENTITY,
            prev_model: Mat4::IDENTITY,
            instance_slot: slot,
            bound: None,
        }
    }
}

fn eval(row: &InstanceRow) -> Option<(u32, AssetId<AshMaterial>, bool)> {
    row.instance_slot.map(|s| (s, row.material.id(), false))
}

fn insert_row(ledger: &mut InstanceLedger, entity: Entity, row: InstanceRow) {
    ledger.rows.insert(entity, row);
    ledger.mark_assembly_stale(entity);
}

#[test]
fn assembly_seed_order_and_pending() {
    let mut fx = Fixture::new();
    let mat = fx.materials.add(AshMaterial::default());
    let [e1, e2, e3] = {
        let mut es = fx.entities(3);
        [es.remove(0), es.remove(0), es.remove(0)]
    };
    let mut ledger = InstanceLedger::default();
    insert_row(&mut ledger, e1, fx.row(mat.clone(), Some(10)));
    insert_row(&mut ledger, e2, fx.row(mat.clone(), Some(20)));
    insert_row(&mut ledger, e3, fx.row(mat, None));
    ledger.assembly_update(&mut eval, false, 0);
    let view = ledger.assembly_view();
    let expected: Vec<u32> = ledger.rows().filter_map(|(_, r)| r.instance_slot).collect();
    assert_eq!(view.slots, expected.as_slice(), "可绘槽与账本行序一致");
    assert_eq!(ledger.len() - view.slots.len(), 1, "缺槽行 = 暂缓 1 行");
    assert_eq!(ledger.assembly().rebuilds_total, 1, "首帧全量播种");
}

#[test]
fn assembly_stale_transitions() {
    let mut fx = Fixture::new();
    let mat = fx.materials.add(AshMaterial::default());
    let e = fx.entities(1).remove(0);
    let mesh_id = fx.meshes.iter().next().map(|(id, _)| id);
    let mut ledger = InstanceLedger::default();
    insert_row(&mut ledger, e, fx.row(mat.clone(), None));
    ledger.assembly_update(&mut eval, false, 0);
    assert!(ledger.assembly_view().slots.is_empty(), "缺槽 = 不可绘");
    ledger.set_instance_slot(e, 7, (mesh_id.unwrap_or_default(), 0, mat.id()));
    ledger.assembly_update(&mut eval, false, 0);
    assert_eq!(ledger.assembly_view().slots, &[7], "槽位到账进入可绘集");
    let reevals_before = ledger.assembly().reevals_total;
    ledger.assembly_update(&mut eval, false, 0);
    assert_eq!(ledger.assembly().reevals_total, reevals_before, "稳定帧零重估");
    assert_eq!(ledger.assembly_view().slots, &[7]);
}

#[test]
fn assembly_material_refcount() {
    let mut fx = Fixture::new();
    let mat = fx.materials.add(AshMaterial::default());
    let other = fx.materials.add(AshMaterial::default());
    let [e1, e2, e3] = {
        let mut es = fx.entities(3);
        [es.remove(0), es.remove(0), es.remove(0)]
    };
    let mut ledger = InstanceLedger::default();
    insert_row(&mut ledger, e1, fx.row(mat.clone(), Some(1)));
    insert_row(&mut ledger, e2, fx.row(mat.clone(), Some(2)));
    insert_row(&mut ledger, e3, fx.row(other, Some(3)));
    ledger.assembly_update(&mut eval, false, 0);
    assert_eq!(ledger.assembly_view().materials.len(), 2);
    ledger.rows.remove(&e1);
    ledger.mark_assembly_stale(e1);
    ledger.assembly_update(&mut eval, false, 0);
    assert_eq!(ledger.assembly_view().materials.len(), 2, "共享材质随剩余行保留");
    let expected: Vec<u32> = ledger.rows().filter_map(|(_, r)| r.instance_slot).collect();
    assert_eq!(ledger.assembly_view().slots, expected, "退场行撤出可绘集（序 = 账本行序）");
    ledger.rows.remove(&e2);
    ledger.mark_assembly_stale(e2);
    ledger.assembly_update(&mut eval, false, 0);
    assert_eq!(ledger.assembly_view().materials.len(), 1, "引用清零的材质出表");
    let expected: Vec<u32> = ledger.rows().filter_map(|(_, r)| r.instance_slot).collect();
    assert_eq!(ledger.assembly_view().slots, expected, "剩余可绘行与账本行序一致");
    assert_eq!(ledger.len() - ledger.assembly_view().slots.len(), 0, "可绘行零暂缓");
}

#[test]
fn assembly_rebuild_triggers() {
    let mut fx = Fixture::new();
    let mat = fx.materials.add(AshMaterial::default());
    let e = fx.entities(1).remove(0);
    let mut ledger = InstanceLedger::default();
    insert_row(&mut ledger, e, fx.row(mat, Some(5)));
    ledger.assembly_update(&mut eval, false, 0);
    let rebuilds = ledger.assembly().rebuilds_total;
    ledger.assembly_update(&mut eval, true, 0);
    assert_eq!(ledger.assembly().rebuilds_total, rebuilds + 1, "锚开关翻转触发全量重建");
    ledger.assembly_update(&mut eval, true, 0);
    assert_eq!(ledger.assembly().rebuilds_total, rebuilds + 1);
    ledger.assembly_update(&mut eval, true, 1);
    assert_eq!(ledger.assembly().rebuilds_total, rebuilds + 2);
}

#[test]
fn assembly_alpha_counter() {
    let mut fx = Fixture::new();
    let mat = fx.materials.add(AshMaterial::default());
    let e = fx.entities(1).remove(0);
    let mut ledger = InstanceLedger::default();
    insert_row(&mut ledger, e, fx.row(mat, Some(3)));
    let mut alpha_eval =
        |row: &InstanceRow| row.instance_slot.map(|s| (s, row.material.id(), true));
    ledger.assembly_update(&mut alpha_eval, false, 0);
    assert_eq!(ledger.assembly_view().alpha_override, 1);
    ledger.rows.remove(&e);
    ledger.mark_assembly_stale(e);
    ledger.assembly_update(&mut alpha_eval, false, 0);
    assert_eq!(ledger.assembly_view().alpha_override, 0, "退场行的 alpha 覆盖计数应已扣除");
}

#[test]
fn assembly_stale_unchanged_short_circuits_without_corrupting_refcounts() {
    let mut fx = Fixture::new();
    let mat = fx.materials.add(AshMaterial::default());
    let e = fx.entities(1).remove(0);
    let mut ledger = InstanceLedger::default();
    insert_row(&mut ledger, e, fx.row(mat, Some(9)));
    ledger.assembly_update(&mut eval, false, 0);
    assert_eq!(ledger.assembly_view().slots, &[9]);
    assert_eq!(ledger.assembly_view().materials.len(), 1);

    ledger.mark_assembly_stale(e);
    ledger.assembly_update(&mut eval, false, 0);
    assert_eq!(ledger.assembly_view().slots, &[9]);
    assert_eq!(ledger.assembly_view().materials.len(), 1);
    assert_eq!(ledger.assembly().rebuilds_total, 1);
}

#[test]
fn pure_texture_streaming_isolates_geometry_shadow_and_emissive_signals() {
    let mut fx = Fixture::new();
    let mat = fx.materials.add(AshMaterial::default());
    let e = fx.entities(1).remove(0);
    let mut ledger = InstanceLedger::default();
    insert_row(&mut ledger, e, fx.row(mat, Some(1)));
    ledger.assembly_update(&mut eval, false, 0);

    // 稳态全干净
    assert!(ledger.is_quiescent());
    assert!(ledger.geometry_clean());
    assert!(ledger.shadow_scene_clean());
    assert!(ledger.emissive_scene_clean());

    // 模拟纯非镂空、非自发光贴图到达：is_quiescent 保持严格为假，但三路子信号均保持干净
    ledger.mark_dirty(e);
    ledger.stats.asset_events = 2;
    ledger.stats.image_asset_events = 2;
    ledger.stats.frame_uploaded_textures = 2;
    assert!(!ledger.is_quiescent(), "is_quiescent 必须保持严格静止语义");
    assert!(ledger.geometry_clean(), "纯贴图流送不得污染几何干净信号");
    assert!(ledger.shadow_scene_clean(), "非镂空贴图不得触发阴影全重刷");
    assert!(ledger.emissive_scene_clean(), "非自发光贴图不得触发自发光表全重建");

    // 镂空贴图首达仅置脏阴影，不影响几何与自发光表
    ledger.stats.frame_uploaded_alpha_mask_textures = 1;
    assert!(ledger.geometry_clean());
    assert!(!ledger.shadow_scene_clean());
    assert!(ledger.emissive_scene_clean());

    // 自发光贴图首达仅置脏自发光表，不影响几何
    ledger.reset_frame_upload_stats();
    ledger.stats.frame_uploaded_emissive_textures = 1;
    assert!(ledger.geometry_clean());
    assert!(ledger.shadow_scene_clean());
    assert!(!ledger.emissive_scene_clean());

    // 网格上传/对象记录写入同时置脏三路
    ledger.reset_frame_upload_stats();
    ledger.stats.frame_uploaded_meshes = 1;
    assert!(!ledger.geometry_clean());
    assert!(!ledger.shadow_scene_clean());
    assert!(!ledger.emissive_scene_clean());
}
