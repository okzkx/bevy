//! CSM 四级联光空间正交拟合与矩阵计算。

use bevy::math::{Mat4, Vec3, Vec4};

/// 级联数量。
pub const SHADOW_CASCADES: usize = 4;
/// shadow map 边长（正方形）。
pub const SHADOW_MAP_SIZE: u32 = 2048;
/// 远级联（级联 3）map 边长。
pub const SHADOW_FAR_MAP_SIZE: u32 = 1024;
/// 级联覆盖近端（米）。
const SHADOW_NEAR_DISTANCE: f32 = 0.5;
/// 级联覆盖远端下限（米）。
const SHADOW_FAR_MIN: f32 = 80.0;
/// 级联覆盖远端上限（米）。
const SHADOW_FAR_MAX: f32 = 400.0;
/// PSSM 混合系数：1 = 纯 log，0 = 均匀。
const SHADOW_SPLIT_LAMBDA: f32 = 0.75;

/// 级间视深（升序，含首尾：`s[0]=near` … `s[4]=far`，长度 = 级数+1）。
#[must_use]
fn cascade_slice_boundaries(near: f32, far: f32) -> [f32; SHADOW_CASCADES + 1] {
    let step = (far / near).max(1.0).sqrt().sqrt();
    let mut bounds = [0.0_f32; SHADOW_CASCADES + 1];
    let mut log = near;
    for (i, slot) in bounds.iter_mut().enumerate() {
        let uniform = near + (far - near) * i as f32 / SHADOW_CASCADES as f32;
        *slot = SHADOW_SPLIT_LAMBDA * log + (1.0 - SHADOW_SPLIT_LAMBDA) * uniform;
        log *= step;
    }
    bounds[0] = near;
    bounds[SHADOW_CASCADES] = far;
    bounds
}

/// 级联矩阵计算的输入（与帧 UBO 同源同帧）。
pub struct ShadowCascadeInput {
    /// inv(view_proj)：视深→NDC 反推切片角。
    pub inv_view_proj: Mat4,
    /// 相机世界位置。
    pub camera_pos: Vec3,
    /// 相机 forward（单位）。
    pub camera_forward: Vec3,
    /// 投影 near（无限反向透视的 z_ndc↔视深换算）。
    pub near: f32,
    /// 指向光源的方向（= 灯实体 back()，与帧 UBO 同值）。
    pub dir_to_light: Vec3,
    /// 场景世界 AABB 并集（无可绘行 = None）。
    pub scene_aabb: Option<(Vec3, Vec3)>,
}

/// 级联拟合结果（逐级联数组，下标 = 级联序号）。
pub struct ShadowCascades {
    pub view_proj: [Mat4; SHADOW_CASCADES],
    /// 各级远端视深（合成端按视深选级）。
    pub splits: [f32; SHADOW_CASCADES],
    /// 一个 shadow texel 的世界边长（米）。
    pub texel_world: [f32; SHADOW_CASCADES],
    /// 1 / 光向盒深（米 → NDC 深度的换算）。
    pub inv_span: [f32; SHADOW_CASCADES],
}

/// 视深 → 无限反向透视的 NDC z（z_ndc = near/d，d ≤ near 时夹到 1）。
#[must_use]
fn view_depth_to_ndc_z(near: f32, d: f32) -> f32 {
    (near / d.max(near)).min(1.0)
}

/// 逐级联光空间正交拟合。
#[must_use]
pub fn cascade_matrices(input: &ShadowCascadeInput) -> ShadowCascades {
    let to_light = if input.dir_to_light.length_squared() > 1e-8 {
        input.dir_to_light.normalize()
    } else {
        Vec3::Y
    };
    let up_ref = if to_light.y.abs() > 0.99 {
        Vec3::X
    } else {
        Vec3::Y
    };
    let axis_x = up_ref.cross(to_light).normalize();
    let axis_y = to_light.cross(axis_x);

    let mut scene_far = 0.0_f32;
    let mut scene_depth: Option<(f32, f32)> = None;
    if let Some((mn, mx)) = input.scene_aabb {
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for &x in &[mn.x, mx.x] {
            for &y in &[mn.y, mx.y] {
                for &z in &[mn.z, mx.z] {
                    let p = Vec3::new(x, y, z);
                    scene_far = scene_far.max((p - input.camera_pos).dot(input.camera_forward));
                    let d = to_light.dot(p);
                    lo = lo.min(d);
                    hi = hi.max(d);
                }
            }
        }
        scene_depth = Some((lo, hi));
    }
    let far = scene_far.clamp(SHADOW_FAR_MIN, SHADOW_FAR_MAX);
    let bounds = cascade_slice_boundaries(SHADOW_NEAR_DISTANCE, far);

    let mut out = ShadowCascades {
        view_proj: [Mat4::IDENTITY; SHADOW_CASCADES],
        splits: [0.0; SHADOW_CASCADES],
        texel_world: [0.0; SHADOW_CASCADES],
        inv_span: [0.0; SHADOW_CASCADES],
    };
    for c in 0..SHADOW_CASCADES {
        let (d0, d1) = (bounds[c], bounds[c + 1]);
        out.splits[c] = d1;
        let mut corners = [Vec3::ZERO; 8];
        let mut k = 0;
        for &d in &[d0, d1] {
            let z = view_depth_to_ndc_z(input.near, d);
            for &x in &[-1.0_f32, 1.0] {
                for &y in &[-1.0_f32, 1.0] {
                    let p = input.inv_view_proj * Vec4::new(x, y, z, 1.0);
                    corners[k] = p.truncate() / p.w;
                    k += 1;
                }
            }
        }
        let center = corners.iter().copied().sum::<Vec3>() / 8.0;
        let radius = corners
            .iter()
            .map(|p| p.distance(center))
            .fold(0.0_f32, f32::max);
        let radius = ((radius * 16.0).ceil() / 16.0).max(0.0625);
        let map_size = if c == SHADOW_CASCADES - 1 {
            SHADOW_FAR_MAP_SIZE
        } else {
            SHADOW_MAP_SIZE
        };
        let texel = 2.0 * radius / map_size as f32;
        let cx = (axis_x.dot(center) / texel).round() * texel;
        let cy = (axis_y.dot(center) / texel).round() * texel;
        let cz = to_light.dot(center);
        let (mut z_bottom, mut z_top) = (cz - radius, cz + radius);
        if let Some((lo, hi)) = scene_depth {
            z_bottom = z_bottom.max(lo - 1.0);
            z_top = z_top.max(hi + 1.0);
        }
        let span = (z_top - z_bottom).max(0.1);
        let inv_half = 1.0 / radius;
        out.view_proj[c] = Mat4::from_cols(
            Vec4::new(
                axis_x.x * inv_half,
                axis_y.x * inv_half,
                to_light.x / span,
                0.0,
            ),
            Vec4::new(
                axis_x.y * inv_half,
                axis_y.y * inv_half,
                to_light.y / span,
                0.0,
            ),
            Vec4::new(
                axis_x.z * inv_half,
                axis_y.z * inv_half,
                to_light.z / span,
                0.0,
            ),
            Vec4::new(-cx * inv_half, -cy * inv_half, -z_bottom / span, 1.0),
        );
        out.texel_world[c] = texel;
        out.inv_span[c] = 1.0 / span;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::{CameraProjection, PerspectiveProjection};
    use bevy::math::Quat;

    fn project(m: &Mat4, p: Vec3) -> Vec3 {
        let clip = *m * p.extend(1.0);
        clip.truncate() / clip.w
    }

    fn camera_input(
        pos: Vec3,
        rot: Quat,
        dir_to_light: Vec3,
        scene_aabb: Option<(Vec3, Vec3)>,
    ) -> ShadowCascadeInput {
        let proj = PerspectiveProjection {
            fov: 1.0,
            aspect_ratio: 1.0,
            ..Default::default()
        };
        let view = Mat4::from_rotation_translation(rot, pos).inverse();
        ShadowCascadeInput {
            inv_view_proj: (proj.get_clip_from_view() * view).inverse(),
            camera_pos: pos,
            camera_forward: rot * Vec3::NEG_Z,
            near: proj.near,
            dir_to_light,
            scene_aabb,
        }
    }

    #[test]
    fn slices_fit_inside_cascades() {
        let light = Vec3::new(0.3, 1.0, 0.2).normalize();
        let input = camera_input(
            Vec3::new(1.0, 2.0, 3.0),
            Quat::from_rotation_y(0.7),
            light,
            None,
        );
        let fit = cascade_matrices(&input);
        let bounds = cascade_slice_boundaries(SHADOW_NEAR_DISTANCE, SHADOW_FAR_MIN);
        assert!((fit.splits[SHADOW_CASCADES - 1] - SHADOW_FAR_MIN).abs() < 1e-4);
        for w in fit.splits.windows(2) {
            assert!(w[0] < w[1], "分割带必须升序: {:?}", fit.splits);
        }
        for c in 0..SHADOW_CASCADES {
            for &d in &[bounds[c], bounds[c + 1]] {
                let z = view_depth_to_ndc_z(input.near, d);
                for &x in &[-1.0_f32, 1.0] {
                    for &y in &[-1.0_f32, 1.0] {
                        let p = input.inv_view_proj * Vec4::new(x, y, z, 1.0);
                        let ndc = project(&fit.view_proj[c], p.truncate() / p.w);
                        assert!(
                            ndc.x.abs() <= 1.001 && ndc.y.abs() <= 1.001,
                            "级联 {c} 角点出 XY 盒: {ndc}"
                        );
                        assert!(
                            (-1e-4..=1.0001).contains(&ndc.z),
                            "级联 {c} 角点出深度盒: {ndc}"
                        );
                    }
                }
            }
            assert!(fit.texel_world[c] > 0.0 && fit.inv_span[c] > 0.0);
        }
    }

    #[test]
    fn tall_caster_toward_sun_stays_in_box() {
        let aabb = (Vec3::new(-20.0, 0.0, -60.0), Vec3::new(20.0, 30.0, 5.0));
        let input = camera_input(
            Vec3::new(0.0, 1.7, 0.0),
            Quat::IDENTITY,
            Vec3::Y,
            Some(aabb),
        );
        let fit = cascade_matrices(&input);
        let receiver = Vec3::new(0.0, 0.0, -3.0);
        let caster = Vec3::new(0.0, 29.0, -3.0);
        let c = fit
            .splits
            .iter()
            .position(|&s| 3.0 <= s)
            .expect("视深 3m 有级联");
        let (r, k) = (
            project(&fit.view_proj[c], receiver),
            project(&fit.view_proj[c], caster),
        );
        assert!(
            (r.x - k.x).abs() < 1e-4 && (r.y - k.y).abs() < 1e-4,
            "同一光线应同 XY: {r} {k}"
        );
        assert!(
            k.z > r.z,
            "投射体必须比接收点更近太阳: caster {k} receiver {r}"
        );
        assert!((0.0..=1.0).contains(&k.z) && (0.0..=1.0).contains(&r.z));
    }

    #[test]
    fn far_follows_scene_extent() {
        let aabb = (Vec3::new(-100.0, 0.0, -150.0), Vec3::new(100.0, 10.0, 0.0));
        let input = camera_input(
            Vec3::new(0.0, 60.0, 20.0),
            Quat::from_rotation_x(-0.6),
            Vec3::Y,
            Some(aabb),
        );
        let far = cascade_matrices(&input).splits[SHADOW_CASCADES - 1];
        assert!(far > SHADOW_FAR_MIN && far <= SHADOW_FAR_MAX, "far = {far}");
    }

    #[test]
    fn texel_grid_stable_under_camera_motion() {
        let light = Vec3::new(0.4, 0.8, -0.3).normalize();
        let aabb = Some((Vec3::new(-30.0, 0.0, -30.0), Vec3::new(30.0, 15.0, 30.0)));
        let a = cascade_matrices(&camera_input(Vec3::ZERO, Quat::IDENTITY, light, aabb));
        let b = cascade_matrices(&camera_input(
            Vec3::new(0.37, 0.11, -0.53),
            Quat::IDENTITY,
            light,
            aabb,
        ));
        let rot = cascade_matrices(&camera_input(
            Vec3::ZERO,
            Quat::from_rotation_y(1.1),
            light,
            aabb,
        ));
        let phase = |v: f32, size: f32| {
            let t = (v + 1.0) * 0.5 * size;
            t - t.floor()
        };
        for c in 0..SHADOW_CASCADES {
            assert_eq!(a.texel_world[c], b.texel_world[c]);
            assert_eq!(a.texel_world[c], rot.texel_world[c]);
            let world = Vec3::new(
                0.2,
                0.0,
                -0.5 * (a.splits[c] + if c == 0 { 0.5 } else { a.splits[c - 1] }),
            );
            let (na, nb) = (
                project(&a.view_proj[c], world),
                project(&b.view_proj[c], world),
            );
            let map_size = if c == SHADOW_CASCADES - 1 {
                SHADOW_FAR_MAP_SIZE
            } else {
                SHADOW_MAP_SIZE
            } as f32;
            for (pa, pb) in [
                (phase(na.x, map_size), phase(nb.x, map_size)),
                (phase(na.y, map_size), phase(nb.y, map_size)),
            ] {
                let diff = (pa - pb).abs();
                assert!(diff.min(1.0 - diff) < 1e-2);
            }
        }
    }
}
