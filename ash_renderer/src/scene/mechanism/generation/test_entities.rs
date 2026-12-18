//! 测试实体生成：按形状创建 primitive，并按形状缓存 mesh、按颜色和 PBR 参数缓存材质。
//! `unique` 可绕过 mesh 缓存，为实体创建独立 mesh 身份。
//! 五种形状均为单位尺寸，大小通过 Transform.scale 设置。

use std::collections::HashMap;

use bevy::prelude::*;

use crate::common::material::{AshMaterial, AshMeshMaterial};
use crate::scene::mechanism::{euler_deg_yxz, ObjectOpError};

/// 测试体形状枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestShape {
    /// 球体（ico 4 细分，半径 0.5）。
    Sphere,
    /// 圆柱体（半径 0.5，高 1.0，沿 Y 轴）。
    Cylinder,
    /// 胶囊体（半径 0.5，总长 1.0，沿 Y 轴）。
    Capsule,
    /// 圆锥体（底半径 0.5，高 1.0，沿 Y 轴）。
    Cone,
    /// 立方体（1×1×1；非均匀缩放 = 墙体遮挡样本）。
    Cuboid,
}

impl TestShape {
    /// 形状的小写名称。
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            TestShape::Sphere => "sphere",
            TestShape::Cylinder => "cylinder",
            TestShape::Capsule => "capsule",
            TestShape::Cone => "cone",
            TestShape::Cuboid => "cuboid",
        }
    }
}

/// 浮点缓存键规范化：将 `-0.0` 归并到 `+0.0`，保证数值等价的材质参数命中同一缓存。
fn canonical_f32_bits(v: f32) -> u32 {
    if v == 0.0 {
        0.0_f32.to_bits()
    } else {
        v.to_bits()
    }
}

/// 材质缓存键：按解析后的真实默认值（`metallic=0.0`、`perceptual_roughness=0.5`、
/// `emissive=[0,0,0]`）编码位模式，避免 `None` 与显式默认值分裂为两份重复材质。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct MaterialKey {
    color: [u32; 3],
    metallic: u32,
    perceptual_roughness: u32,
    emissive: [u32; 3],
}

impl MaterialKey {
    fn from_resolved(
        color: [f32; 3],
        metallic: f32,
        perceptual_roughness: f32,
        emissive: [f32; 3],
    ) -> Self {
        Self {
            color: color.map(canonical_f32_bits),
            metallic: canonical_f32_bits(metallic),
            perceptual_roughness: canonical_f32_bits(perceptual_roughness),
            emissive: emissive.map(canonical_f32_bits),
        }
    }
}

/// 测试体创建参数束（对应 BRP `spawn_shape` 与程序化测试体调用，消除多参函数签名）。
#[derive(Debug, Clone)]
pub struct TestShapeParams<'a> {
    pub shape: TestShape,
    /// `base_color`（sRGB `[0,1]`）。
    pub color: [f32; 3],
    /// 金属度（缺省 0.0）。
    pub metallic: Option<f32>,
    /// 感知粗糙度（缺省 0.5）。
    pub perceptual_roughness: Option<f32>,
    /// 自发光（线性 RGB；缺省 `[0.0; 3]`）。
    pub emissive: Option<[f32; 3]>,
    pub translation: Option<Vec3>,
    /// 欧拉角 YXZ 度数（与 `TransformEdit` 同口径）。
    pub rotation_euler_deg: Option<Vec3>,
    pub scale: Option<Vec3>,
    pub name: Option<&'a str>,
    /// 绕过形状缓存直造独立 mesh 资产。
    pub unique: bool,
}

impl<'a> TestShapeParams<'a> {
    /// 按形状与颜色构造默认测试体参数。
    #[must_use]
    pub fn new(shape: TestShape, color: [f32; 3]) -> Self {
        Self {
            shape,
            color,
            metallic: None,
            perceptual_roughness: None,
            emissive: None,
            translation: None,
            rotation_euler_deg: None,
            scale: None,
            name: None,
            unique: false,
        }
    }
}

/// 延迟创建的测试资产缓存；首次需要时才创建并登记资源。
#[derive(Resource, Default)]
struct TestShapeAssets {
    meshes: HashMap<TestShape, Handle<Mesh>>,
    materials: HashMap<MaterialKey, Handle<AshMaterial>>,
}

/// 创建结果与资产身份。
#[derive(Debug)]
pub struct TestShapeReadback {
    pub entity: Entity,
    pub shape: TestShape,
    pub mesh: AssetId<Mesh>,
    pub material: AssetId<AshMaterial>,
    /// 本次是否新建了 mesh 资产（false = 缓存命中共享柄，零新上传）。
    pub mesh_created: bool,
}

/// 按形状创建 mesh、按颜色与可选 PBR 参数创建材质，并生成带指定变换的独立实体。
///
/// # Errors
/// 参数含非有限数、`Assets<Mesh>`/`Assets<StandardMaterial>` 缺席或形状网格构造失败时返回错误。
pub fn spawn_test_shape(
    world: &mut World,
    params: TestShapeParams<'_>,
) -> Result<TestShapeReadback, ObjectOpError> {
    let metallic = params.metallic.unwrap_or(0.0);
    let perceptual_roughness = params.perceptual_roughness.unwrap_or(0.5);
    let emissive = params.emissive.unwrap_or([0.0; 3]);
    if !params.color.iter().all(|v| v.is_finite())
        || !metallic.is_finite()
        || !perceptual_roughness.is_finite()
        || !emissive.iter().all(|v| v.is_finite())
        || params.translation.is_some_and(|v| !v.is_finite())
        || params.rotation_euler_deg.is_some_and(|v| !v.is_finite())
        || params.scale.is_some_and(|v| !v.is_finite())
    {
        return Err(ObjectOpError::InvalidParams(
            "测试体颜色/PBR/变换参数须全部为有限数".into(),
        ));
    }
    if !world.contains_resource::<Assets<Mesh>>() {
        return Err(ObjectOpError::ResourceMissing("Assets<Mesh>"));
    }
    if !world.contains_resource::<Assets<AshMaterial>>() {
        return Err(ObjectOpError::ResourceMissing("Assets<AshMaterial>"));
    }

    // unique 为每个实体创建独立 mesh 资产；默认复用缓存 mesh。
    let (mesh_handle, mesh_created) = if params.unique {
        let mesh = build_shape_mesh(params.shape)?;
        let handle = world
            .get_resource_mut::<Assets<Mesh>>()
            .ok_or(ObjectOpError::ResourceMissing("Assets<Mesh>"))?
            .add(mesh);
        (handle, true)
    } else {
        match world
            .get_resource::<TestShapeAssets>()
            .and_then(|a| a.meshes.get(&params.shape))
            .cloned()
        {
            Some(handle) => (handle, false),
            None => {
                let mesh = build_shape_mesh(params.shape)?;
                let handle = world
                    .get_resource_mut::<Assets<Mesh>>()
                    .ok_or(ObjectOpError::ResourceMissing("Assets<Mesh>"))?
                    .add(mesh);
                world
                    .get_resource_or_insert_with(TestShapeAssets::default)
                    .meshes
                    .insert(params.shape, handle.clone());
                (handle, true)
            }
        }
    };
    let key = MaterialKey::from_resolved(params.color, metallic, perceptual_roughness, emissive);
    let material_handle = match world
        .get_resource::<TestShapeAssets>()
        .and_then(|a| a.materials.get(&key))
        .cloned()
    {
        Some(handle) => handle,
        None => {
            let handle = world
                .get_resource_mut::<Assets<AshMaterial>>()
                .ok_or(ObjectOpError::ResourceMissing("Assets<AshMaterial>"))?
                .add(AshMaterial {
                    base_color: Color::srgb(params.color[0], params.color[1], params.color[2]),
                    metallic,
                    perceptual_roughness,
                    emissive: bevy::color::LinearRgba::rgb(emissive[0], emissive[1], emissive[2]),
                    ..Default::default()
                });
            world
                .get_resource_or_insert_with(TestShapeAssets::default)
                .materials
                .insert(key, handle.clone());
            handle
        }
    };
    let mut transform = Transform::IDENTITY;
    if let Some(t) = params.translation {
        transform.translation = t;
    }
    if let Some(r) = params.rotation_euler_deg {
        transform.rotation = euler_deg_yxz(r);
    }
    if let Some(s) = params.scale {
        transform.scale = s;
    }
    let name = params
        .name
        .map(str::to_owned)
        .unwrap_or_else(|| format!("测试体-{}", params.shape.as_str()));
    let mesh = mesh_handle.id();
    let material = material_handle.id();
    let entity = world
        .spawn((
            Mesh3d(mesh_handle),
            AshMeshMaterial(material_handle),
            transform,
            Name::new(name),
        ))
        .id();
    Ok(TestShapeReadback {
        entity,
        shape: params.shape,
        mesh,
        material,
        mesh_created,
    })
}

/// 构造指定形状的网格；构造失败时返回参数错误。
fn build_shape_mesh(shape: TestShape) -> Result<Mesh, ObjectOpError> {
    match shape {
        TestShape::Sphere => Sphere::new(0.5)
            .mesh()
            .ico(4)
            .map_err(|e| ObjectOpError::InvalidParams(format!("球体细分失败：{e}"))),
        TestShape::Cylinder => Ok(Cylinder::new(0.5, 1.0).mesh().build()),
        TestShape::Capsule => Ok(Capsule3d::new(0.5, 1.0).mesh().build()),
        TestShape::Cone => Ok(Cone::new(0.5, 1.0).mesh().build()),
        TestShape::Cuboid => Ok(Cuboid::new(1.0, 1.0, 1.0).mesh().build()),
    }
}

#[cfg(test)]
mod tests {
    use super::{spawn_test_shape, TestShape, TestShapeParams};
    use crate::common::material::AshMaterial;
    use crate::scene::mechanism::{apply_transform_edit, ObjectOpError, TransformEdit};
    use bevy::{
        math::{EulerRot, Quat, Vec3},
        prelude::*,
    };

    #[test]
    fn spawn_shape_rotation_tuple_matches_transform_edit_order() {
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<AshMaterial>>();
        let euler = Vec3::new(23.0, 41.0, -17.0);
        let readback = spawn_test_shape(
            &mut world,
            TestShapeParams {
                rotation_euler_deg: Some(euler),
                ..TestShapeParams::new(TestShape::Cuboid, [0.8, 0.8, 0.8])
            },
        )
        .expect("测试 cuboid 构建应成功");
        apply_transform_edit(
            &mut world,
            readback.entity,
            TransformEdit {
                rotation_euler_deg: Some(euler),
                ..Default::default()
            },
        )
        .expect("新实体应包含 Transform");
        let from_spawn = world.get::<Transform>(readback.entity).unwrap().rotation;
        let from_edit = Quat::from_euler(
            EulerRot::YXZ,
            euler.x.to_radians(),
            euler.y.to_radians(),
            euler.z.to_radians(),
        );
        assert!(from_spawn.abs_diff_eq(from_edit, 1e-6));
    }

    #[test]
    fn material_key_normalizes_defaults_and_returns_error_when_assets_missing() {
        let mut empty_world = World::new();
        assert!(matches!(
            spawn_test_shape(
                &mut empty_world,
                TestShapeParams::new(TestShape::Sphere, [0.5, 0.5, 0.5]),
            ),
            Err(ObjectOpError::ResourceMissing("Assets<Mesh>"))
        ));

        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<AshMaterial>>();
        let a = spawn_test_shape(
            &mut world,
            TestShapeParams::new(TestShape::Sphere, [0.5, 0.5, 0.5]),
        )
        .unwrap();
        let b = spawn_test_shape(
            &mut world,
            TestShapeParams {
                metallic: Some(0.0),
                perceptual_roughness: Some(0.5),
                emissive: Some([-0.0, 0.0, 0.0]),
                ..TestShapeParams::new(TestShape::Sphere, [0.5, 0.5, 0.5])
            },
        )
        .unwrap();
        assert_eq!(a.material, b.material, "显式默认值应复用同一材质缓存");
        assert_eq!(world.resource::<Assets<AshMaterial>>().len(), 1);
    }
}
