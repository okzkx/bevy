//! LOD 阶梯测试体生成：基准档复用 [`spawn_test_shape`]，level 1.. 渐粗变体按形状缓存并登记进
//! [`LodGroups`]。居住在 `generation/` 而非 `assets/`，彻底打破 `assets → generation → editing → assets`
//! 循环依赖。

use std::collections::HashMap;

use bevy::prelude::*;

use crate::render::MAX_LOD_LEVELS;
use crate::scene::mechanism::{LodGroups, ObjectOpError};

use super::test_entities::{spawn_test_shape, TestShape, TestShapeParams};

/// LOD 阶梯读回：实体号与各档资产身份（对账锚点，BRP `spawn_lod` 返回值）。
#[derive(Debug)]
pub struct LodLadderReadback {
    pub entity: Entity,
    /// 各档 mesh 资产身份（level 0 = 基准，与实体 Mesh3d 同身份）。
    pub levels: Vec<AssetId<Mesh>>,
}

/// 延迟创建的 LOD 变体网格缓存（形状 × 档位 → 句柄，同参共享零新资产）。
#[derive(Resource, Default)]
struct LodLadderVariants {
    variants: HashMap<(TestShape, u32), Handle<Mesh>>,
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
/// 形状不支持阶梯、所需资源缺席或 mesh 构造失败时返回错误。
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
        // unique：变体同样绕缓存直造（每阶梯独立四档资产，流送压测前提）
        let cached = if unique {
            None
        } else {
            world
                .get_resource::<LodLadderVariants>()
                .and_then(|v| v.variants.get(&(shape, level)).cloned())
        };
        let handle = match cached {
            Some(handle) => handle,
            None => {
                let mesh = build_lod_mesh(shape, level)?;
                let handle = world
                    .get_resource_mut::<Assets<Mesh>>()
                    .ok_or(ObjectOpError::ResourceMissing("Assets<Mesh>"))?
                    .add(mesh);
                if !unique {
                    world
                        .get_resource_or_insert_with(LodLadderVariants::default)
                        .variants
                        .insert((shape, level), handle.clone());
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
    use super::{spawn_lod_ladder, LodGroups, ObjectOpError, TestShape};
    use bevy::prelude::*;

    #[test]
    fn spawn_lod_ladder_registers_four_levels_and_reuses_variants() {
        let mut world = World::new();
        assert!(matches!(
            spawn_lod_ladder(&mut world, TestShape::Sphere, [0.8, 0.8, 0.8], None, None, None, false),
            Err(ObjectOpError::ResourceMissing("LodGroups"))
        ));

        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<crate::common::material::AshMaterial>>();
        world.init_resource::<LodGroups>();

        let a = spawn_lod_ladder(
            &mut world,
            TestShape::Sphere,
            [0.8, 0.8, 0.8],
            None,
            None,
            None,
            false,
        )
        .expect("首次 LOD 阶梯应成功");
        let b = spawn_lod_ladder(
            &mut world,
            TestShape::Sphere,
            [0.8, 0.8, 0.8],
            None,
            None,
            None,
            false,
        )
        .expect("重复 LOD 阶梯应共享缓存");
        assert_eq!(a.levels.len(), 4);
        assert_eq!(a.levels, b.levels);
    }
}
