//! 自发光面光源聚合与功率过滤纯逻辑：由世界空间包围盒与材质自发光因子估算辐射功率，
//! 按相对最高功率比例与绝对下限两道门槛过滤微弱装饰光点，避免密集室内场景满屏线框叠糊。

use bevy::math::Vec3;
use bevy::prelude::Entity;

/// 一个候选自发光面光源实体的世界空间聚合描述。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EmissiveAreaLight {
    pub entity: Entity,
    pub wmin: Vec3,
    pub wmax: Vec3,
    pub center: Vec3,
    pub extents: Vec3,
    pub color_linear: [f32; 3],
    /// 估算辐射功率（线性亮度 × 近似发射面积）。
    pub power: f32,
}

/// 计算自发光实体的近似辐射功率；非自发光（线性亮度 <= 1e-4）返回 `0.0`。
///
/// 面积口径：`half_box_area = xy + yz + zx`（薄灯板约等于单面发光面积，立体灯罩约等于半表面积）；
/// 挂有自发光贴图时乘 `0.65` 折减（贴图通常只有局部发光图案，避免大墙面贴图淹没纯灯板）。
#[must_use]
pub fn estimate_emissive_power(
    emissive_linear: [f32; 3],
    extents: Vec3,
    has_emissive_texture: bool,
) -> f32 {
    let r = emissive_linear[0].max(0.0);
    let g = emissive_linear[1].max(0.0);
    let b = emissive_linear[2].max(0.0);
    if !(r.is_finite() && g.is_finite() && b.is_finite()) {
        return 0.0;
    }
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if luma <= 1e-4 {
        return 0.0;
    }
    let ex = extents.x.abs().max(1e-3);
    let ey = extents.y.abs().max(1e-3);
    let ez = extents.z.abs().max(1e-3);
    let half_box_area = (ex * ey + ey * ez + ez * ex).max(1e-4);
    let tex_factor = if has_emissive_texture { 0.65 } else { 1.0 };
    luma * half_box_area * tex_factor
}

/// 按降序排好序的自发光列表，返回 `(场景最高功率, 实际门槛, 通过门槛的前缀切片)`。
#[must_use]
pub fn filter_emissive_by_power(
    sorted_desc: &[EmissiveAreaLight],
    threshold_ratio: f32,
    min_power: f32,
) -> (f32, f32, &[EmissiveAreaLight]) {
    let Some(first) = sorted_desc.first() else {
        return (0.0, 0.0, &[]);
    };
    let max_power = first.power.max(0.0);
    let ratio = threshold_ratio.clamp(0.0, 1.0);
    let floor = min_power.max(0.0);
    let effective = (max_power * ratio).max(floor);
    let keep = sorted_desc
        .iter()
        .take_while(|item| item.power >= effective)
        .count();
    (max_power, effective, &sorted_desc[..keep])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(index: u32, power: f32) -> EmissiveAreaLight {
        EmissiveAreaLight {
            entity: Entity::from_raw_u32(index).unwrap(),
            wmin: Vec3::ZERO,
            wmax: Vec3::ONE,
            center: Vec3::splat(0.5),
            extents: Vec3::ONE,
            color_linear: [1.0, 1.0, 1.0],
            power,
        }
    }

    #[test]
    fn estimate_power_rejects_black_and_scales_with_area_and_luma() {
        assert_eq!(estimate_emissive_power([0.0, 0.0, 0.0], Vec3::ONE, false), 0.0);
        let p_small = estimate_emissive_power([10.0, 10.0, 10.0], Vec3::new(0.5, 0.02, 0.5), false);
        let p_big = estimate_emissive_power([10.0, 10.0, 10.0], Vec3::new(2.0, 0.02, 2.0), false);
        assert!(p_big > p_small * 10.0);
        let p_tex = estimate_emissive_power([10.0, 10.0, 10.0], Vec3::new(2.0, 0.02, 2.0), true);
        assert!(p_tex < p_big && p_tex > 0.0);
    }

    #[test]
    fn filter_emissive_respects_relative_ratio_and_absolute_floor() {
        let items = [
            sample(1, 100.0),
            sample(2, 40.0),
            sample(3, 8.0),
            sample(4, 1.5),
        ];
        let (max_p, thr, kept) = filter_emissive_by_power(&items, 0.05, 0.0);
        assert!((max_p - 100.0).abs() < 1e-5);
        assert!((thr - 5.0).abs() < 1e-5);
        assert_eq!(kept.len(), 3);

        let (_, thr2, kept2) = filter_emissive_by_power(&items, 0.05, 50.0);
        assert!((thr2 - 50.0).abs() < 1e-5);
        assert_eq!(kept2.len(), 1);

        let (_, _, all) = filter_emissive_by_power(&items, 0.0, 0.0);
        assert_eq!(all.len(), 4);
    }
}
