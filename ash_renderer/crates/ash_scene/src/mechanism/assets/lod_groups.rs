//! LOD 组登记处：逻辑 mesh → 各档变体柄的 CPU 侧映射账——flush
//! 上传链按它把档位资产一并盘点上传，draw_frame 的 LOD 表写入按它取各档
//! 资产，BRP `lod_census` 按它报组信息。纯 CPU 侧账本，零 Vulkan 代码
//!（池槽位现查 [`MeshPool`](ash_render_core::MeshPool)，与"GPU 足迹不进账本"同纪律）。
//!
//! 测试阶梯实体生成在 `scene::mechanism::generation::lod_ladder`，本登记处只负责
//! 纯查表映射，不反向依赖 `generation/` 或 `editing/`。

use std::collections::HashMap;

use bevy::prelude::*;

use ash_render_core::{MeshPool, MeshSlot, MAX_LOD_LEVELS};

/// LOD 组登记处：基准 mesh 身份 → 各档变体柄（level 0 = 基准自身），加
/// level → base 反查（档位资产到货时重挂引用行 LOD 脏标用）。
///
/// 换代号：每次 `register` 发生实质变化时递增——DrawList 组装的锚解析以
/// `levels_of` 为输入，换组 = 锚解析变，组装缓存凭换代号触发全量重建
///（消费端 [`crate::InstanceLedger`] 比对上次组装的换代号）。
#[derive(Resource, Default)]
pub struct LodGroups {
    by_base: HashMap<AssetId<Mesh>, [Option<Handle<Mesh>>; MAX_LOD_LEVELS as usize]>,
    level_to_base: HashMap<AssetId<Mesh>, AssetId<Mesh>>,
    generation: u64,
}

impl LodGroups {
    /// 登记换代号（每次 register 递增；组装缓存换形触发键）。
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 登记一组 LOD：`levels[0]` = 基准柄自身（与实体 Mesh3d 同柄），
    /// `levels[1..]` = 渐粗变体；不足 [`MAX_LOD_LEVELS`] 的尾档留 None
    ///（哨兵，消费端向更细档回退）。同基准重复登记时：映射身份完全未变则幂等跳过
    ///（不递增 `generation`），映射有变时先清理旧组的 `level_to_base` 反查再覆盖。
    pub fn register(&mut self, levels: [Option<Handle<Mesh>>; MAX_LOD_LEVELS as usize]) {
        let Some(base) = levels[0].as_ref().map(Handle::id) else {
            return; // 无基准 = 空组，不登记（调用方保证 level 0 必有）
        };
        let new_ids: [Option<AssetId<Mesh>>; MAX_LOD_LEVELS as usize] =
            std::array::from_fn(|i| levels[i].as_ref().map(Handle::id));
        if let Some(existing) = self.by_base.get(&base) {
            let old_ids: [Option<AssetId<Mesh>>; MAX_LOD_LEVELS as usize] =
                std::array::from_fn(|i| existing[i].as_ref().map(Handle::id));
            if old_ids == new_ids {
                return;
            }
            for old_id in old_ids.into_iter().flatten() {
                if self.level_to_base.get(&old_id) == Some(&base) {
                    self.level_to_base.remove(&old_id);
                }
            }
        }
        let mut group: [Option<Handle<Mesh>>; MAX_LOD_LEVELS as usize] = Default::default();
        for (level, handle) in levels.into_iter().enumerate() {
            if let Some(handle) = handle {
                self.level_to_base.insert(handle.id(), base);
                group[level] = Some(handle);
            }
        }
        self.by_base.insert(base, group);
        self.generation += 1;
    }

    /// 基准 mesh 的各档变体柄（查无 = 该 mesh 不在 LOD 组内——非阶梯实体，
    /// 消费端全部走哨兵回退）。
    #[must_use]
    pub fn levels_of(
        &self,
        id: AssetId<Mesh>,
    ) -> Option<&[Option<Handle<Mesh>>; MAX_LOD_LEVELS as usize]> {
        self.by_base.get(&id)
    }

    /// 档位资产 → 所属基准身份（档位到货重挂引用行的反查口）。
    #[must_use]
    pub fn base_of(&self, id: AssetId<Mesh>) -> Option<AssetId<Mesh>> {
        self.level_to_base.get(&id).copied()
    }

    /// 解析基准 mesh 在 `floor_anchor` 开关下的可绘锚身份与句柄（上传锚腿用）。
    #[must_use]
    pub fn anchor_of(
        &self,
        base_handle: &Handle<Mesh>,
        floor_anchor: bool,
    ) -> (AssetId<Mesh>, Handle<Mesh>) {
        let base_id = base_handle.id();
        if floor_anchor
            && let Some(levels) = self.by_base.get(&base_id)
        {
            let level = super::residency::anchor_level(
                true,
                levels[(MAX_LOD_LEVELS - 1) as usize].is_some(),
            ) as usize;
            if let Some(handle) = &levels[level] {
                return (handle.id(), handle.clone());
            }
        }
        (base_id, base_handle.clone())
    }

    /// 仅解析可绘锚资产身份（免克隆 `Handle`，供 DrawList 组装热路径用）。
    #[must_use]
    pub fn anchor_id_of(&self, base_id: AssetId<Mesh>, floor_anchor: bool) -> AssetId<Mesh> {
        if floor_anchor
            && let Some(levels) = self.by_base.get(&base_id)
        {
            let level = super::residency::anchor_level(
                true,
                levels[(MAX_LOD_LEVELS - 1) as usize].is_some(),
            ) as usize;
            if let Some(handle) = &levels[level] {
                return handle.id();
            }
        }
        base_id
    }

    /// 优先查询基准网格（LOD 0）的驻留槽；基准档被保底锚淘汰时，按由细到粗顺序回退到首个已驻留变体槽。
    #[must_use]
    pub fn resident_mesh_slot<'a>(
        &self,
        pool: &'a MeshPool,
        mesh_id: AssetId<Mesh>,
    ) -> Option<&'a MeshSlot> {
        if let Some(slot) = pool.resident(mesh_id) {
            return Some(slot);
        }
        let levels = self.by_base.get(&mesh_id)?;
        for handle in levels
            .iter()
            .skip(1)
            .take((MAX_LOD_LEVELS as usize).saturating_sub(1))
        {
            if let Some(handle) = handle
                && let Some(slot) = pool.resident(handle.id())
            {
                return Some(slot);
            }
        }
        None
    }

    /// 解析 LOD 组的光追 BLAS 资产身份（与 `objects[slot]` 所绑定的 `anchor_id` 保持同源）：
    /// - `floor_anchor = false`（默认）：优先选最细已驻留档（LOD 0，按由细到粗 `0..MAX_LOD_LEVELS` 回退），
    ///   与 `ensure_object_record` 写入 `objects[slot]` 的 LOD 0 索引/顶点区间严格一致；
    /// - `floor_anchor = true`：优先选保底锚档（LOD 3，与 `objects[slot]` 一致），未驻留时按由细到粗回退。
    #[must_use]
    pub fn blas_asset_id_with(
        &self,
        is_resident: impl Fn(AssetId<Mesh>) -> bool,
        mesh_id: AssetId<Mesh>,
        floor_anchor: bool,
    ) -> AssetId<Mesh> {
        let anchor_id = self.anchor_id_of(mesh_id, floor_anchor);
        if is_resident(anchor_id) {
            return anchor_id;
        }
        let Some(levels) = self.by_base.get(&mesh_id) else {
            return anchor_id;
        };
        for handle in levels.iter().flatten() {
            let id = handle.id();
            if is_resident(id) {
                return id;
            }
        }
        anchor_id
    }

    /// 委托 [`Self::blas_asset_id_with`] 按 [`MeshPool`] 驻留态解析光追 BLAS 资产身份。
    #[must_use]
    pub fn blas_asset_id(
        &self,
        pool: &MeshPool,
        mesh_id: AssetId<Mesh>,
        floor_anchor: bool,
    ) -> AssetId<Mesh> {
        self.blas_asset_id_with(|id| pool.resident(id).is_some(), mesh_id, floor_anchor)
    }
}

#[cfg(test)]
mod tests {
    use super::{LodGroups, MAX_LOD_LEVELS};
    use bevy::prelude::*;

    /// 登记映射的往返：levels_of 按基准身份取全档、base_of 反查逐档成立、
    /// 未登记身份查无（消费端哨兵回退的判定前提）。
    #[test]
    fn register_and_lookup_roundtrip() {
        let mut meshes = Assets::<Mesh>::default();
        let sphere = |subdiv: u32| {
            Sphere::new(0.5)
                .mesh()
                .ico(subdiv)
                .expect("细分上限内不失败")
        };
        let handles: Vec<Handle<Mesh>> =
            (0..MAX_LOD_LEVELS).map(|_| meshes.add(sphere(4))).collect();
        let base_id = handles[0].id();
        let mut groups = LodGroups::default();
        let mut arr: [Option<Handle<Mesh>>; MAX_LOD_LEVELS as usize] = Default::default();
        for (i, h) in handles.iter().enumerate() {
            arr[i] = Some(h.clone());
        }
        groups.register(arr);
        let levels = groups.levels_of(base_id).expect("基准身份必命中");
        assert_eq!(
            levels[0].as_ref().map(bevy::asset::Handle::id),
            Some(base_id)
        );
        for handle in &handles {
            assert_eq!(groups.base_of(handle.id()), Some(base_id), "逐档反查归基准");
        }
        // 未登记身份查无（非阶梯实体走哨兵回退的前提）
        let other = meshes.add(sphere(4));
        assert!(groups.levels_of(other.id()).is_none());
        assert!(groups.base_of(other.id()).is_none());
    }

    /// S4-7：相同组重复登记不得盲增 generation；换组必须清理旧档位的 `level_to_base` 反查。
    #[test]
    fn register_skips_unchanged_and_cleans_stale_reverse_entries() {
        let mut meshes = Assets::<Mesh>::default();
        let sphere = || Sphere::new(0.5).mesh().ico(1).expect("细分上限内不失败");
        let base = meshes.add(sphere());
        let old_l1 = meshes.add(sphere());
        let new_l1 = meshes.add(sphere());

        let mut groups = LodGroups::default();
        let make_arr = |l1: Handle<Mesh>| {
            let mut arr: [Option<Handle<Mesh>>; MAX_LOD_LEVELS as usize] = Default::default();
            arr[0] = Some(base.clone());
            arr[1] = Some(l1);
            arr
        };

        groups.register(make_arr(old_l1.clone()));
        assert_eq!(groups.generation(), 1);
        assert_eq!(groups.base_of(old_l1.id()), Some(base.id()));

        // 相同映射重复登记：generation 不得递增
        groups.register(make_arr(old_l1.clone()));
        assert_eq!(groups.generation(), 1);

        // 替换 l1：旧反查必须清掉，新反查生效且 generation +1
        groups.register(make_arr(new_l1.clone()));
        assert_eq!(groups.generation(), 2);
        assert_eq!(groups.base_of(old_l1.id()), None);
        assert_eq!(groups.base_of(new_l1.id()), Some(base.id()));
    }

    #[test]
    fn anchor_of_resolves_floor_or_base_consistently() {
        let mut meshes = Assets::<Mesh>::default();
        let sphere = || Sphere::new(0.5).mesh().ico(1).expect("细分上限内不失败");
        let handles: Vec<Handle<Mesh>> =
            (0..MAX_LOD_LEVELS).map(|_| meshes.add(sphere())).collect();
        let mut arr: [Option<Handle<Mesh>>; MAX_LOD_LEVELS as usize] = Default::default();
        for (i, h) in handles.iter().enumerate() {
            arr[i] = Some(h.clone());
        }
        let mut groups = LodGroups::default();
        groups.register(arr);

        let base = &handles[0];
        let floor = &handles[(MAX_LOD_LEVELS - 1) as usize];
        assert_eq!(groups.anchor_of(base, false).0, base.id());
        assert_eq!(groups.anchor_id_of(base.id(), false), base.id());
        assert_eq!(groups.anchor_of(base, true).0, floor.id());
        assert_eq!(groups.anchor_id_of(base.id(), true), floor.id());
    }

    #[test]
    fn blas_asset_id_matches_object_record_anchor_under_both_floor_modes() {
        let mut meshes = Assets::<Mesh>::default();
        let sphere = || Sphere::new(0.5).mesh().ico(1).expect("细分上限内不失败");
        let handles: Vec<Handle<Mesh>> =
            (0..MAX_LOD_LEVELS).map(|_| meshes.add(sphere())).collect();
        let mut arr: [Option<Handle<Mesh>>; MAX_LOD_LEVELS as usize] = Default::default();
        for (i, h) in handles.iter().enumerate() {
            arr[i] = Some(h.clone());
        }
        let mut groups = LodGroups::default();
        groups.register(arr);

        let lod0 = handles[0].id();
        let lod1 = handles[1].id();
        let lod3 = handles[(MAX_LOD_LEVELS - 1) as usize].id();

        // 默认 floor_anchor = false：全部已驻留时必须选 LOD 0（与 objects[slot] 严格同源，不得选 LOD 3）。
        assert_eq!(
            groups.blas_asset_id_with(|_| true, lod0, false),
            lod0,
            "floor_anchor=false 下 BLAS 必须与 objects[slot] 同取 LOD 0"
        );
        // LOD 0 尚未驻留时按由细到粗回退到首个已驻留档（LOD 1，而非最粗 LOD 3）。
        assert_eq!(
            groups.blas_asset_id_with(|id| id == lod1 || id == lod3, lod0, false),
            lod1
        );
        // floor_anchor = true：优先选保底锚档 LOD 3（与 objects[slot] 同源）。
        assert_eq!(
            groups.blas_asset_id_with(|_| true, lod0, true),
            lod3,
            "floor_anchor=true 下 BLAS 必须与 objects[slot] 同取保底锚 LOD 3"
        );
        // floor_anchor = true 且 LOD 3 暂未驻留时按由细到粗回退到已驻留档。
        assert_eq!(
            groups.blas_asset_id_with(|id| id == lod0, lod0, true),
            lod0
        );
        // 未登记 LOD 组的普通网格恒返回自身。
        let plain = meshes.add(sphere()).id();
        assert_eq!(groups.blas_asset_id_with(|_| true, plain, false), plain);
        assert_eq!(groups.blas_asset_id_with(|_| true, plain, true), plain);
    }
}
