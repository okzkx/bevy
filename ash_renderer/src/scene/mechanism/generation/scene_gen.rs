//! 运行期场景生成：共享资产句柄批量生成实例，或按空间块生成并管理实例。
//! 生成位置由 seed 和实例索引确定；相同参数可重现相同位置。

use crate::common::material::{AshMaterial, AshMeshMaterial};
use crate::scene::mechanism::{primitive_parts, ObjectOpError};
use bevy::prelude::*;

/// 生成器参数：克隆源 + 规模 + 布局。全部显式给值（无缺省推导——
/// 复现的前提是参数完整），校验在 [`generate_instances`]。
#[derive(Debug, Clone)]
pub struct SceneGenParams {
    /// 克隆源（可渲染 primitive）：柄与基础变换的来源。
    pub source: Entity,
    /// 实例总数。
    pub count: u32,
    /// 横向列数；行数 = count 向上取整除列数。方阵铺满的调用方给
    /// `ceil(sqrt(count))`。
    pub columns: u32,
    /// 相邻实例的网格间距（世界单位）。
    pub spacing: f32,
    /// 随机种子：抖动位置的散列基。
    pub seed: u64,
    /// 位置抖动幅度（世界单位；x/z 分别偏移 [-jitter, jitter)；0 = 整齐网格）。
    pub jitter: f32,
}

/// 生成读回：计数与柄身份（写后读对账用）。柄身份 = 首个实例的
/// mesh/material 资产 id（全部克隆自同一源，批量内恒同源）。
#[derive(Debug)]
pub struct SceneGenReadback {
    pub spawned: u32,
    /// 第一个与最后一个新实体（次帧账本入行对账的锚点）。
    pub first: Entity,
    pub last: Entity,
    pub mesh: AssetId<Mesh>,
    pub material: AssetId<AshMaterial>,
}

/// 生成网格实例并按索引编号；实体共享源资产且不带父实体。
///
/// # Errors
/// 源实体缺席/非 primitive/缺 Transform；参数为 0（count/columns）或
/// spacing 非正（协议面校验，不产出半批实体——spawn 前先全量校验）。
pub fn generate_instances(
    world: &mut World,
    p: SceneGenParams,
) -> Result<SceneGenReadback, ObjectOpError> {
    if p.count == 0 || p.columns == 0 {
        // 规模参数无效属于参数错误，不是空操作。
        return Err(ObjectOpError::InvalidParams(
            "count/columns 须 > 0（空场景直接不生成，删除走 chunk_despawn）".into(),
        ));
    }
    check_layout(p.spacing, p.jitter)?;
    let (mesh, material, base) = primitive_parts(world, p.source)?;
    let source_name = world
        .get::<Name>(p.source)
        .map(|n| n.as_str().to_owned())
        .unwrap_or_default();
    let first = spawn_one(world, &mesh, &material, &base, &source_name, 0, &p);
    let mut last = first;
    for i in 1..p.count {
        last = spawn_one(world, &mesh, &material, &base, &source_name, i, &p);
    }
    Ok(SceneGenReadback {
        spawned: p.count,
        first,
        last,
        mesh: mesh.0.id(),
        material: material.0.id(),
    })
}

/// 布局参数校验：spacing 须为有限正数、jitter 须为有限非负数。
pub(super) fn check_layout(spacing: f32, jitter: f32) -> Result<(), ObjectOpError> {
    if !spacing.is_finite() || spacing <= 0.0 || !jitter.is_finite() || jitter < 0.0 {
        return Err(ObjectOpError::InvalidParams(format!(
            "spacing({spacing}) 须为有限正数、jitter({jitter}) 须为有限非负数"
        )));
    }
    Ok(())
}

/// 网格第 `i` 格的偏移：列行 = `(i % columns, i / columns)`。
/// 索引很大时转换为 f32 可能失去整数精度。
pub(super) fn grid_offset(i: u32, columns: u32, spacing: f32) -> Vec3 {
    let col = (i % columns) as f32;
    let row = (i / columns) as f32;
    Vec3::new(col * spacing, 0.0, row * spacing)
}

/// 按种子散列给 x/z 加 [-jitter, jitter) 的确定性抖动；jitter 为 0 时不动。
pub(super) fn add_jitter(v: &mut Vec3, seed: u64, index: u32, jitter: f32) {
    if jitter > 0.0 {
        v.x += (hash01(seed, index, 0) - 0.5) * 2.0 * jitter;
        v.z += (hash01(seed, index, 1) - 0.5) * 2.0 * jitter;
    }
}

/// 铺一个实例：网格位置加种子抖动（见 [`hash01`]）。克隆 = 共享柄，不产生新资产。
fn spawn_one(
    world: &mut World,
    mesh: &Mesh3d,
    material: &AshMeshMaterial,
    base: &Transform,
    source_name: &str,
    i: u32,
    p: &SceneGenParams,
) -> Entity {
    let mut translation = base.translation + grid_offset(i, p.columns, p.spacing);
    add_jitter(&mut translation, p.seed, i, p.jitter);
    let mut transform = *base;
    transform.translation = translation;
    let name = format!("{source_name}#gen{i:05}");
    world
        .spawn((mesh.clone(), material.clone(), transform, Name::new(name)))
        .id()
}

/// 按 seed、实例索引和通道生成 [0,1) 的确定性散列值。
fn hash01(seed: u64, index: u32, channel: u64) -> f32 {
    let mut z = seed
        ^ u64::from(index).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ channel.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    // 取高 24 位并缩放到 [0,1)。
    (z >> 40) as f32 / (1u64 << 24) as f32
}

#[cfg(test)]
mod tests {
    use super::check_layout;

    #[test]
    fn check_layout_rejects_nan_and_infinity() {
        assert!(check_layout(f32::NAN, 0.0).is_err());
        assert!(check_layout(f32::INFINITY, 0.0).is_err());
        assert!(check_layout(1.0, f32::NAN).is_err());
        assert!(check_layout(1.0, f32::INFINITY).is_err());
        assert!(check_layout(1.0, 0.0).is_ok());
    }
}
