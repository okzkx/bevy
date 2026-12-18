//! 纯 CPU 视锥平面提取、包围盒保守可见判定与 LOD 缺口位图解码（零 Vulkan / 上层通道依赖）。
//! 供可见性链、阴影级联裁剪与场景驻留管理器共用。

use bevy::math::{Mat4, Vec2, Vec3, Vec4};

use crate::core::contracts::lod::MAX_LOD_LEVELS;

/// 视锥六平面提取（Gribb-Hartmann，列主序 `view_proj`）：每个平面是 world 空间
/// 半空间 `(a,b,c,d)`，**`dot(p, plane) ≥ 0` 为内侧**。顺序 = 左/右/下/上/近/远；
/// 法线不归一化（内外判定只看符号）。
#[must_use]
pub fn frustum_planes(view_proj: &Mat4) -> [Vec4; 6] {
    let (r0, r1, r2, r3) = (
        view_proj.row(0),
        view_proj.row(1),
        view_proj.row(2),
        view_proj.row(3),
    );
    [
        r0 + r3, // x_c + w_c ≥ 0（左）
        r3 - r0, // w_c − x_c ≥ 0（右）
        r1 + r3, // y_c + w_c ≥ 0（下）
        r3 - r1, // w_c − y_c ≥ 0（上）
        r2,      // z_c ≥ 0（近，D3D 型 clip volume）
        r3 - r2, // w_c − z_c ≥ 0（远）
    ]
}

/// AABB 对单平面的整盒排除判定：法线同号侧的 p 顶点落在半空间外 = 全盒在外。
#[must_use]
fn aabb_outside_plane(plane: Vec4, min: Vec3, max: Vec3) -> bool {
    let p = Vec3::new(
        if plane.x >= 0.0 { max.x } else { min.x },
        if plane.y >= 0.0 { max.y } else { min.y },
        if plane.z >= 0.0 { max.z } else { min.z },
    );
    plane.truncate().dot(p) + plane.w < 0.0
}

/// AABB 与视锥的保守可见判定（与 `cull.wgsl` 逐位同语义）。
#[must_use]
pub fn aabb_visible(planes: &[Vec4; 6], min: Vec3, max: Vec3) -> bool {
    !planes.iter().any(|&p| aabb_outside_plane(p, min, max))
}

/// AABB 投屏参照（CPU 侧，`occlusion.wgsl` 同语义）：8 世界角点全投影——
/// 像素矩形（min/max，Y 翻转与正高度视口直出同约定）+ NDC z 的 MAX（物体
/// 深度值上界）。任一角点 `w ≤ 0` → `None`（恒判可见，与 shader 早退同语义）。
#[must_use]
pub fn aabb_screen_rect(
    view_proj: &Mat4,
    model: &Mat4,
    aabb_min: [f32; 3],
    aabb_max: [f32; 3],
    screen: [f32; 2],
) -> Option<(Vec2, Vec2, f32)> {
    let mut px_min = Vec2::splat(f32::INFINITY);
    let mut px_max = Vec2::splat(f32::NEG_INFINITY);
    let mut depth_max = f32::NEG_INFINITY;
    for x in 0..2 {
        for y in 0..2 {
            for z in 0..2 {
                let corner = Vec4::new(
                    if x == 1 { aabb_max[0] } else { aabb_min[0] },
                    if y == 1 { aabb_max[1] } else { aabb_min[1] },
                    if z == 1 { aabb_max[2] } else { aabb_min[2] },
                    1.0,
                );
                let world = *model * corner;
                let clip = *view_proj * world;
                if clip.w <= 0.0 {
                    return None;
                }
                let ndc = Vec2::new(clip.x, clip.y) / clip.w;
                let px = (ndc * Vec2::new(0.5, -0.5) + Vec2::splat(0.5)) * Vec2::from_array(screen);
                px_min = px_min.min(px);
                px_max = px_max.max(px);
                depth_max = depth_max.max(clip.z / clip.w);
            }
        }
    }
    Some((px_min, px_max, depth_max))
}

/// 把 GPU 缺口位图字解码为置位的 LOD 档位号列表。
#[must_use]
pub fn decode_lod_gap_bits(bits: u32) -> Vec<u32> {
    (0..MAX_LOD_LEVELS)
        .filter(|level| (bits >> level) & 1 == 1)
        .collect()
}

#[cfg(test)]
mod tests {
    use bevy::math::{Mat4, Vec3, Vec4};

    use super::{aabb_outside_plane, aabb_visible, decode_lod_gap_bits, frustum_planes};

    /// 恒等 view_proj 的六平面 = NDC 盒半空间（D3D 型 Z[0,1]），钉死行组合约定。
    #[test]
    fn identity_planes_are_ndc_box() {
        let planes = frustum_planes(&Mat4::IDENTITY);
        let close = |a: Vec4, b: [f32; 4]| {
            a.to_array()
                .iter()
                .zip(b)
                .all(|(x, y)| (x - y).abs() < 1e-6)
        };
        assert!(close(planes[0], [1.0, 0.0, 0.0, 1.0]), "左 = row0+row3");
        assert!(close(planes[1], [-1.0, 0.0, 0.0, 1.0]), "右 = row3−row0");
        assert!(close(planes[2], [0.0, 1.0, 0.0, 1.0]), "下 = row1+row3");
        assert!(close(planes[3], [0.0, -1.0, 0.0, 1.0]), "上 = row3−row1");
        assert!(close(planes[4], [0.0, 0.0, 1.0, 0.0]), "近 = row2（Z≥0）");
        assert!(close(planes[5], [0.0, 0.0, -1.0, 1.0]), "远 = row3−row2");
    }

    /// 恒等视锥（= 盒 [-1,1]²×[0,1]）下的可见性判定：内部/跨界/外部三态。
    #[test]
    fn identity_frustum_visibility() {
        let planes = frustum_planes(&Mat4::IDENTITY);
        assert!(aabb_visible(&planes, Vec3::splat(-0.5), Vec3::splat(0.5)));
        assert!(aabb_visible(
            &planes,
            Vec3::new(-1.5, -0.5, 0.5),
            Vec3::new(-0.5, 0.5, 0.5)
        ));
        assert!(!aabb_visible(
            &planes,
            Vec3::new(-3.0, -0.5, 0.5),
            Vec3::new(-2.0, 0.5, 0.5)
        ));
        assert!(!aabb_visible(
            &planes,
            Vec3::new(-0.5, -0.5, -2.0),
            Vec3::new(0.5, 0.5, -0.1)
        ));
        assert!(aabb_visible(
            &planes,
            Vec3::new(-0.5, -0.5, -0.5),
            Vec3::new(0.5, 0.5, 0.5)
        ));
        assert!(!aabb_visible(
            &planes,
            Vec3::new(-0.5, -0.5, 2.0),
            Vec3::new(0.5, 0.5, 3.0)
        ));
    }

    /// 单平面 p 顶点选择的方向性：法线分量符号决定取 max/min 侧。
    #[test]
    fn p_vertex_selection() {
        let plane = Vec4::new(1.0, -1.0, 0.0, 0.0);
        assert!(!aabb_outside_plane(plane, Vec3::ZERO, Vec3::ONE));
        assert!(aabb_outside_plane(
            plane,
            Vec3::new(-4.0, 2.0, 0.0),
            Vec3::new(-2.0, 4.0, 1.0),
        ));
    }

    #[test]
    fn decode_lod_gap_bits_unpacks_set_levels() {
        assert_eq!(decode_lod_gap_bits(0b101), vec![0, 2]);
        assert_eq!(decode_lod_gap_bits(0b1010), vec![1, 3]);
        assert!(decode_lod_gap_bits(0).is_empty());
    }
}
