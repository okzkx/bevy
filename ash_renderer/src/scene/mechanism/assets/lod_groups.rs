//! LOD 组登记处：逻辑 mesh → 各档变体柄的 CPU 侧映射账——flush
//! 上传链按它把档位资产一并盘点上传，draw_frame 的 LOD 表写入按它取各档
//! 资产，BRP `lod_census` 按它报组信息。纯 CPU 侧账本，零 Vulkan 代码
//!（池槽位现查 [`MeshPool`](crate::render::MeshPool)，与"GPU 足迹不进账本"同纪律）。
//!
//! 形状口径：LOD 阶梯仅支持 sphere（ico 细分参数面
//! 4/3/2/1 四档）——其余四形状无细分参数，扩形状 = 加 builder 参数映射，
//! 无结构代价。基准档（level 0）复用测试体的形状缓存柄（同参零新资产），
//! level 1.. 按形状缓存进本资源——重复 spawn 阶梯共享柄零重传。
//!
//! 异步边界：阶梯档位是程序化网格、随实体首次盘点同步进容器即时上传；
//! "请求 → 上传"由驻留管理器（[`super::residency`]）账面驱动，本登记处只
//! 供查表。

use std::collections::HashMap;

use bevy::prelude::*;

use crate::render::MAX_LOD_LEVELS;
use crate::scene::mechanism::{spawn_test_shape, ObjectOpError, TestShape, TestShapeParams};

/// LOD 组登记处：基准 mesh 身份 → 各档变体柄（level 0 = 基准自身），加
/// level → base 反查（档位资产到货时重挂引用行 LOD 脏标用）与变体网格
/// 缓存（形状 × 档位 → 柄，同参共享零新资产）。
///
/// 换代号：每次 `register` 递增——DrawList 组装的锚解析以
/// `levels_of` 为输入，换组 = 锚解析变，组装缓存凭换代号触发全量重建
///（消费端 [`crate::scene::InstanceLedger`] 比对上次组装的换代号）。
#[derive(Resource, Default)]
pub struct LodGroups {
    by_base: HashMap<AssetId<Mesh>, [Option<Handle<Mesh>>; MAX_LOD_LEVELS as usize]>,
    level_to_base: HashMap<AssetId<Mesh>, AssetId<Mesh>>,
    variants: HashMap<(TestShape, u32), Handle<Mesh>>,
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

    /// 变体缓存命中（查缓存只读借用，构 mesh 与登记各自独占借用——World
    /// 借用不并存）。
    #[must_use]
    pub fn cached_variant(&self, shape: TestShape, level: u32) -> Option<Handle<Mesh>> {
        self.variants.get(&(shape, level)).cloned()
    }

    /// 登记档位变体缓存（构造后调用；同键覆盖以新柄为准）。
    pub fn insert_variant(&mut self, shape: TestShape, level: u32, handle: Handle<Mesh>) {
        self.variants.insert((shape, level), handle);
    }
}

/// LOD 阶梯读回：实体号与各档资产身份（对账锚点，BRP `spawn_lod` 返回值）。
#[derive(Debug)]
pub struct LodLadderReadback {
    pub entity: Entity,
    /// 各档 mesh 资产身份（level 0 = 基准，与实体 Mesh3d 同身份）。
    pub levels: Vec<AssetId<Mesh>>,
}

/// 档位细分阶梯：sphere = ico 细分 4/3/2/1（三角形数约
/// 1280/320/80/20，四档覆盖"近清远粗"的可观测跨度）。level 0 与测试体
/// 形状缓存同参数（ico 4）——基准柄复用零重复资产。
fn build_lod_mesh(shape: TestShape, level: u32) -> Result<Mesh, ObjectOpError> {
    match shape {
        TestShape::Sphere => {
            let subdivisions = match level {
                0 => 4,
                1 => 3,
                2 => 2,
                3 => 1,
                _ => {
                    return Err(ObjectOpError::InvalidParams(format!(
                        "LOD 档位 {level} 越界（0..{MAX_LOD_LEVELS}）"
                    )))
                }
            };
            Sphere::new(0.5).mesh().ico(subdivisions).map_err(|e| {
                ObjectOpError::InvalidParams(format!("球体细分 {subdivisions} 失败：{e}"))
            })
        }
        _ => Err(ObjectOpError::InvalidParams(
            "LOD 阶梯仅支持 sphere（ico 细分参数面）；其余形状无细分参数，扩形状 = 加 builder 映射"
                .into(),
        )),
    }
}

/// spawn 一个 LOD 阶梯测试体：基准档走 [`spawn_test_shape`]（复用形状/
/// 材质缓存），level 1.. 档位网格按形状缓存构造并登记进 [`LodGroups`]。
/// 账本经 Added 通道自动入行；档位资产随该行首次盘点一并上传（upload
/// 链的 LOD 组盘点段）。
///
/// # Errors
/// 形状不支持阶梯 / mesh 构造失败（细分越限——单位口径下实际不可达）。
pub fn spawn_lod_ladder(
    world: &mut World,
    shape: TestShape,
    color: [f32; 3],
    translation: Option<Vec3>,
    scale: Option<Vec3>,
    name: Option<&str>,
    unique: bool,
) -> Result<LodLadderReadback, ObjectOpError> {
    if shape != TestShape::Sphere {
        return Err(ObjectOpError::InvalidParams(
            "LOD 阶梯仅支持 sphere（ico 细分参数面 4/3/2/1）".into(),
        ));
    }
    if !world.contains_resource::<LodGroups>() {
        return Err(ObjectOpError::ResourceMissing("LodGroups"));
    }
    let readback = spawn_test_shape(
        world,
        TestShapeParams {
            translation,
            scale,
            name,
            unique,
            ..TestShapeParams::new(shape, color)
        },
    )?;
    let base_handle = world
        .get::<Mesh3d>(readback.entity)
        .map(|m| m.0.clone())
        .ok_or_else(|| ObjectOpError::InvalidParams("spawn 返回实体缺 Mesh3d——状态矛盾".into()))?;
    let mut levels: [Option<Handle<Mesh>>; MAX_LOD_LEVELS as usize] = Default::default();
    levels[0] = Some(base_handle);
    for level in 1..MAX_LOD_LEVELS {
        // 借用逐段独占：查缓存（只读）→ 构造 + 入容器（Assets 独占）→
        // 登记缓存（LodGroups 独占）——World 双可变借用不并存
        // unique：变体同样绕缓存直造（每阶梯独立四档资产，流送压测前提）
        let cached = world
            .get_resource::<LodGroups>()
            .ok_or(ObjectOpError::ResourceMissing("LodGroups"))?
            .cached_variant(shape, level);
        let handle = match cached {
            Some(handle) if !unique => handle,
            _ => {
                let mesh = build_lod_mesh(shape, level)?;
                let handle = world
                    .get_resource_mut::<Assets<Mesh>>()
                    .ok_or(ObjectOpError::ResourceMissing("Assets<Mesh>"))?
                    .add(mesh);
                if !unique {
                    world
                        .get_resource_mut::<LodGroups>()
                        .ok_or(ObjectOpError::ResourceMissing("LodGroups"))?
                        .insert_variant(shape, level, handle.clone());
                }
                handle
            }
        };
        levels[level as usize] = Some(handle);
    }
    let registered: Vec<AssetId<Mesh>> = levels.iter().flatten().map(Handle::id).collect();
    world
        .get_resource_mut::<LodGroups>()
        .ok_or(ObjectOpError::ResourceMissing("LodGroups"))?
        .register(levels);
    Ok(LodLadderReadback {
        entity: readback.entity,
        levels: registered,
    })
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
}
