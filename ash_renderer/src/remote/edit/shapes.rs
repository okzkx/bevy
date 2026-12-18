//! BRP 测试实体方法族：`spawn_shape` 造五形状之一的单个测试体（颜色/PBR 参数 →
//! 按参数复用的 StandardMaterial），`spawn_lod` 造 LOD 阶梯测试体——遮挡对/墙体
//! 样本与通用测试载具。操作本体在 [`crate::scene::spawn_test_shape`]
//! 等机制层封装，本模块只做参数解析与协议错误映射。

use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use crate::scene::{spawn_lod_ladder, spawn_test_shape, TestShape, TestShapeParams};

use super::objects::object_op_error;
use crate::remote::common::params::parse_params;

use ash_macros::system;

/// 缺省颜色：灰白（sRGB）。
const DEFAULT_COLOR: [f32; 3] = [0.8, 0.8, 0.8];

/// `ash_renderer/spawn_shape` 的请求参数：形状必填，其余可选（缺省 =
/// 灰白色 / 原点 / 零旋转 / 单位缩放 / 默认名"测试体-\<shape\>"）。
#[derive(serde::Deserialize)]
struct SpawnShapeParams {
    shape: TestShape,
    /// base_color，sRGB `[0,1]` 三元组。
    #[serde(default)]
    color: Option<[f32; 3]>,
    /// 金属度 `[0,1]`（PBR 参数面；缺省 = StandardMaterial 默认 0）。
    #[serde(default)]
    metallic: Option<f32>,
    /// 感知粗糙度 `[0,1]`（PBR 参数面；缺省 = StandardMaterial 默认 0.5）。
    #[serde(default)]
    perceptual_roughness: Option<f32>,
    /// 自发光（线性 rgb；缺省 = 不发光）。用它造可复现的自发光几何体。
    #[serde(default)]
    emissive: Option<[f32; 3]>,
    #[serde(default)]
    translation: Option<[f32; 3]>,
    /// 欧拉角 YXZ 度数（与 set_transform/属性面板同口径）。
    #[serde(default)]
    rotation_euler_deg: Option<[f32; 3]>,
    /// 非均匀缩放直出墙体遮挡样本（cuboid）。
    #[serde(default)]
    scale: Option<[f32; 3]>,
    #[serde(default)]
    name: Option<String>,
    /// 绕过形状缓存直造新资产（流送压测：每实体独立 mesh 身份）。
    #[serde(default)]
    unique: Option<bool>,
}

/// `ash_renderer/spawn_shape`：造一个测试体。mesh 按形状缓存、材质按颜色与 PBR
/// 参数缓存——同参重复 spawn 共享柄零新资产，首次形状/参数走一次上传。账本经
/// Added 通道自动入行，画面次帧可见。返回实体号、资产身份与 mesh_created（对账锚点）。
#[system]
pub(crate) fn spawn_shape(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: SpawnShapeParams = parse_params(params, "params 缺失：需要 shape")?;
    let color = p.color.unwrap_or(DEFAULT_COLOR);
    let readback = spawn_test_shape(
        world,
        TestShapeParams {
            shape: p.shape,
            color,
            metallic: p.metallic,
            perceptual_roughness: p.perceptual_roughness,
            emissive: p.emissive,
            translation: p.translation.map(Vec3::from_array),
            rotation_euler_deg: p.rotation_euler_deg.map(Vec3::from_array),
            scale: p.scale.map(Vec3::from_array),
            name: p.name.as_deref(),
            unique: p.unique.unwrap_or(false),
        },
    )
    .map_err(object_op_error)?;
    Ok(json!({
        "entity": readback.entity.to_string(),
        "shape": readback.shape.as_str(),
        "mesh": readback.mesh.to_string(),
        "material": readback.material.to_string(),
        "mesh_created": readback.mesh_created,
    }))
}

/// `ash_renderer/spawn_lod` 的请求参数：sphere 阶梯（ico 细分 4/3/2/1 四档，
/// 形状口径见 lod_groups 模块注释），其余可选缺省同 spawn_shape。
#[derive(serde::Deserialize)]
struct SpawnLodParams {
    shape: TestShape,
    #[serde(default)]
    color: Option<[f32; 3]>,
    #[serde(default)]
    translation: Option<[f32; 3]>,
    #[serde(default)]
    scale: Option<[f32; 3]>,
    #[serde(default)]
    name: Option<String>,
    /// 绕过形状/变体缓存直造新资产（流送压测）。
    #[serde(default)]
    unique: Option<bool>,
}

/// `ash_renderer/spawn_lod`：造一个 LOD 阶梯测试体（基准档复用形状缓存，档位
/// 变体按形状缓存，登记进 LodGroups；档位资产随该实体首次盘点一并上传）。返回
/// 实体号与各档资产身份（对账锚点）。
#[system]
pub(crate) fn spawn_lod(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: SpawnLodParams = parse_params(params, "params 缺席：需要 shape")?;
    let color = p.color.unwrap_or(DEFAULT_COLOR);
    let readback = spawn_lod_ladder(
        world,
        p.shape,
        color,
        p.translation.map(Vec3::from_array),
        p.scale.map(Vec3::from_array),
        p.name.as_deref(),
        p.unique.unwrap_or(false),
    )
    .map_err(object_op_error)?;
    Ok(json!({
        "entity": readback.entity.to_string(),
        "levels": readback.levels.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
    }))
}
