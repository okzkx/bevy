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

//! 一类型一文件：`LodGroups` / `LodLadderReadback` 各占一个子文件，本 `mod.rs` 统一重导出，
//! 旧导入路径 `assets::lod_registry::X` 保持不变。

mod lod_groups;
mod lod_ladder_readback;

use bevy::prelude::*;

use crate::render::MAX_LOD_LEVELS;
use crate::scene::mechanism::{spawn_test_shape, ObjectOpError, TestShape};

pub use self::lod_groups::LodGroups;
pub use self::lod_ladder_readback::LodLadderReadback;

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
    let readback = spawn_test_shape(
        world,
        shape,
        color,
        None,
        None,
        None,
        translation,
        None,
        scale,
        name,
        unique,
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
        let handle = match world.resource::<LodGroups>().cached_variant(shape, level) {
            Some(handle) if !unique => handle,
            _ => {
                let mesh = build_lod_mesh(shape, level)?;
                let handle = world.resource_mut::<Assets<Mesh>>().add(mesh);
                if !unique {
                    world
                        .resource_mut::<LodGroups>()
                        .insert_variant(shape, level, handle.clone());
                }
                handle
            }
        };
        levels[level as usize] = Some(handle);
    }
    let registered: Vec<AssetId<Mesh>> = levels.iter().flatten().map(Handle::id).collect();
    world.resource_mut::<LodGroups>().register(levels);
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
}
