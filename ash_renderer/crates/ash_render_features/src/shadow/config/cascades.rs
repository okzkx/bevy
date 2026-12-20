//! 稳定 CSM 四级联光空间正交拟合：固定 `shadow_distance` + 解析视锥切片最小包围球
//! + 世界原点精确 texel snapping + 硬件 `depthClamp` 紧深度盒，消除旋转边缘爬行与 350 m 长管。

use bevy::math::{Mat4, Vec3, Vec4};

use ash_render_core::core::math::frustum::frustum_planes;

/// 级联数量。
pub const SHADOW_CASCADES: usize = 4;
/// PSSM 混合系数：1 = 纯 log，0 = 均匀。
const SHADOW_SPLIT_LAMBDA: f32 = 0.76;
/// 级联分割有效近距基准（米）：与相机 `0.1 m` 贴脸近裁剪解耦，避免 `c0` 被拽短至 7 m；
/// `bounds[0]` 仍锁定真实 `camera.near` 保证贴脸零漏影。
const SPLIT_EFFECTIVE_NEAR: f32 = 2.5;
/// 小场景最短有效阴影覆盖远距（米），与相机位姿无关。
const MIN_EFFECTIVE_SHADOW_DISTANCE: f32 = 60.0;
/// 硬件 `depthClamp` 开启时向太阳侧保留的局部投射体深度裕量（米）。
const DEPTH_CLAMP_CASTER_MARGINS: [f32; SHADOW_CASCADES] = [20.0, 35.0, 55.0, 80.0];

/// 级间视深（升序，含首尾：`s[0]=near` … `s[4]=far`，长度 = 级数+1）。
#[must_use]
pub fn cascade_slice_boundaries(near: f32, far: f32) -> [f32; SHADOW_CASCADES + 1] {
    let n_real = near.max(0.05);
    let f = far.max(n_real + 1.0);
    let n_split = n_real.max(SPLIT_EFFECTIVE_NEAR).min(f * 0.25);
    let step = (f / n_split).sqrt().sqrt();
    let mut bounds = [0.0_f32; SHADOW_CASCADES + 1];
    let mut log = n_split;
    for (i, slot) in bounds.iter_mut().enumerate() {
        let uniform = n_split + (f - n_split) * i as f32 / SHADOW_CASCADES as f32;
        *slot = SHADOW_SPLIT_LAMBDA * log + (1.0 - SHADOW_SPLIT_LAMBDA) * uniform;
        log *= step;
    }
    bounds[0] = n_real;
    bounds[SHADOW_CASCADES] = f;
    bounds
}

/// 按配置远距与场景对角线（仅随场景变化、与相机完全无关）确定固定阴影覆盖远距。
#[must_use]
pub fn effective_shadow_distance(configured_distance: f32, scene_aabb: Option<(Vec3, Vec3)>) -> f32 {
    let base = configured_distance.clamp(30.0, 400.0);
    match scene_aabb {
        Some((mn, mx)) => {
            let diag = (mx - mn).length();
            if diag > 1.0 {
                base.min((diag * 1.15).max(MIN_EFFECTIVE_SHADOW_DISTANCE))
            } else {
                base
            }
        }
        None => base,
    }
}

/// 级联矩阵计算的输入（与帧 UBO 同源同帧）。
pub struct ShadowCascadeInput {
    /// 相机世界位置。
    pub camera_pos: Vec3,
    /// 相机 forward（单位）。
    pub camera_forward: Vec3,
    /// 投影 near（d0 对齐相机 near，消灭贴脸漏影）。
    pub near: f32,
    /// 垂直视场角（弧度）。
    pub fov: f32,
    /// 视口宽高比。
    pub aspect_ratio: f32,
    /// 指向光源的方向（单位）。
    pub dir_to_light: Vec3,
    /// 场景世界 AABB 并集（无可绘行 = None）。
    pub scene_aabb: Option<(Vec3, Vec3)>,
    /// 档位/用户配置的阴影覆盖远距（米）。
    pub shadow_distance: f32,
    /// 各级联光盒外扩裕量倍率（1.0 = 无外扩，>1.0 供远级联缓存平移缓冲）。
    pub cascade_margins: [f32; SHADOW_CASCADES],
    /// 各级联阴影图分辨率（像素）。
    pub map_sizes: [u32; SHADOW_CASCADES],
    /// 是否启用了硬件 `depthClamp`（true = 紧深度盒 + 剔除放宽近太阳面防高大投射体被剔）。
    pub depth_clamp_enabled: bool,
}

/// 单个级联的完整光空间拟合产物（供缓存调度与 UBO 打包共用）。
#[derive(Clone, Copy, Debug)]
pub struct CascadeFit {
    pub view_proj: Mat4,
    /// 阴影剔除用六平面（开启 `depthClamp` 时近太阳面延伸至场景顶，不误剔高处屋顶/树冠）。
    pub cull_planes: [Vec4; 6],
    pub texel_world: f32,
    pub inv_span: f32,
    /// 齐整后的光空间 XY 中心（米）。
    pub light_center_xy: [f32; 2],
    /// 切片球中心在光向的投影（米）。
    pub light_z: f32,
    /// 外扩裕量允许的安全平移半径（米）：相机切片中心偏离超过此值须立即刷新缓存。
    pub safe_radius: f32,
}

/// 四级联拟合结果。
#[derive(Clone, Copy, Debug)]
pub struct ShadowCascades {
    pub cascades: [CascadeFit; SHADOW_CASCADES],
    /// 各级远端视深（合成端按视深选级）。
    pub splits: [f32; SHADOW_CASCADES],
    /// 光空间基底 (axis_x, axis_y, to_light)，供缓存调度测算切片中心偏移。
    pub light_axes: [Vec3; 3],
    /// 逐级联未对齐的切片中心光空间坐标 (x, y, z)，供外扩裕量越界判定。
    pub slice_centers_light: [[f32; 3]; SHADOW_CASCADES],
}

impl ShadowCascades {
    #[must_use]
    pub fn identity() -> Self {
        let fit = CascadeFit {
            view_proj: Mat4::IDENTITY,
            cull_planes: frustum_planes(&Mat4::IDENTITY),
            texel_world: 1.0,
            inv_span: 0.0,
            light_center_xy: [0.0; 2],
            light_z: 0.0,
            safe_radius: 0.0,
        };
        Self {
            cascades: [fit; SHADOW_CASCADES],
            splits: [f32::INFINITY; SHADOW_CASCADES],
            light_axes: [Vec3::X, Vec3::Z, Vec3::Y],
            slice_centers_light: [[0.0; 3]; SHADOW_CASCADES],
        }
    }
}

/// 逐级联稳定光空间正交拟合。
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
    let forward = if input.camera_forward.length_squared() > 1e-8 {
        input.camera_forward.normalize()
    } else {
        Vec3::NEG_Z
    };

    let mut scene_depth: Option<(f32, f32)> = None;
    if let Some((mn, mx)) = input.scene_aabb {
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for &x in &[mn.x, mx.x] {
            for &y in &[mn.y, mx.y] {
                for &z in &[mn.z, mx.z] {
                    let d = to_light.dot(Vec3::new(x, y, z));
                    lo = lo.min(d);
                    hi = hi.max(d);
                }
            }
        }
        scene_depth = Some((lo, hi));
    }

    let far = effective_shadow_distance(input.shadow_distance, input.scene_aabb);
    let bounds = cascade_slice_boundaries(input.near, far);

    // 解析计算视锥截面半宽高切线（仅依赖投影参数，与相机旋转/平移零关联）
    let tan_y = bevy::math::ops::tan(input.fov.clamp(0.1, 3.0) * 0.5);
    let tan_x = tan_y * input.aspect_ratio.max(0.1);
    let k = tan_x * tan_x + tan_y * tan_y;

    let mut out = ShadowCascades::identity();
    out.light_axes = [axis_x, axis_y, to_light];

    for c in 0..SHADOW_CASCADES {
        let (d0, d1) = (bounds[c], bounds[c + 1]);
        out.splits[c] = d1;

        // 对称视锥切片 [d0, d1] 的解析最小外接球：d_c 与 base_radius 严格不随旋转/平移漂移
        let z_opt = 0.5 * (d0 + d1) * (1.0 + k);
        let (d_c, base_radius) = if z_opt <= d1 {
            let dz = d1 - z_opt;
            (z_opt, (dz * dz + d1 * d1 * k).sqrt())
        } else {
            (d1, d1 * k.sqrt())
        };

        let margin = input.cascade_margins[c].max(1.0);
        // 半径向上量化到 1/16 m，确保 texel 尺度完全恒定
        let radius = ((base_radius * margin * 16.0).ceil() / 16.0).max(0.0625);
        let safe_radius = ((radius - base_radius) * 0.85).max(0.0);

        let center = input.camera_pos + forward * d_c;
        let map_size = input.map_sizes[c].max(1) as f32;
        let texel = 2.0 * radius / map_size;

        let raw_x = axis_x.dot(center);
        let raw_y = axis_y.dot(center);
        let cz = to_light.dot(center);
        out.slice_centers_light[c] = [raw_x, raw_y, cz];

        // 世界原点锚定 texel snapping：仅整 texel 跳变，消除旋转与平移爬行
        let cx = (raw_x / texel).round() * texel;
        let cy = (raw_y / texel).round() * texel;

        let (mut z_bottom, mut z_top) = (cz - radius, cz + radius);
        let mut cull_z_top = z_top;
        if input.depth_clamp_enabled {
            // 硬件 depthClamp 开启：深度盒紧贴接收球 + 局部投射体裕量，保留高深度精度；
            // 剔除远太阳面（plane 5）推至场景顶，确保高处屋顶/树冠进入光栅器并被 clamp 至 z=1.0
            z_top += DEPTH_CLAMP_CASTER_MARGINS[c];
            if let Some((lo, hi)) = scene_depth {
                z_bottom = z_bottom.max(lo - 1.0);
                z_top = z_top.min((hi + 2.0).max(z_bottom + 2.0));
                cull_z_top = z_top.max(hi + 2.0);
            } else {
                cull_z_top = z_top;
            }
        } else if let Some((lo, hi)) = scene_depth {
            z_bottom = z_bottom.max(lo - 1.0);
            z_top = z_top.max(hi + 1.0);
            cull_z_top = z_top;
        }
        let span = (z_top - z_bottom).max(0.1);
        let inv_half = 1.0 / radius;
        let view_proj = Mat4::from_cols(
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
        let mut cull_planes = frustum_planes(&view_proj);
        if input.depth_clamp_enabled && cull_z_top > z_top {
            // 替换近太阳侧剔除面（plane 5：dot(p, -to_light) + cull_z_top >= 0）
            cull_planes[5] = Vec4::new(-to_light.x, -to_light.y, -to_light.z, cull_z_top);
        }
        out.cascades[c] = CascadeFit {
            view_proj,
            cull_planes,
            texel_world: texel,
            inv_span: 1.0 / span,
            light_center_xy: [cx, cy],
            light_z: cz,
            safe_radius,
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash_render_core::core::math::frustum::aabb_visible;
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
        depth_clamp_enabled: bool,
    ) -> (ShadowCascadeInput, Mat4) {
        let proj = PerspectiveProjection {
            fov: 1.0,
            aspect_ratio: 16.0 / 9.0,
            ..Default::default()
        };
        let view = Mat4::from_rotation_translation(rot, pos).inverse();
        let inv_vp = (proj.get_clip_from_view() * view).inverse();
        (
            ShadowCascadeInput {
                camera_pos: pos,
                camera_forward: rot * Vec3::NEG_Z,
                near: proj.near,
                fov: proj.fov,
                aspect_ratio: proj.aspect_ratio,
                dir_to_light,
                scene_aabb,
                shadow_distance: 140.0,
                cascade_margins: [1.0, 1.15, 1.20, 1.25],
                map_sizes: [2048, 2048, 2048, 1024],
                depth_clamp_enabled,
            },
            inv_vp,
        )
    }

    #[test]
    fn slices_fit_inside_cascades() {
        let light = Vec3::new(0.3, 1.0, 0.2).normalize();
        let (input, inv_vp) = camera_input(
            Vec3::new(1.0, 2.0, 3.0),
            Quat::from_rotation_y(0.7),
            light,
            None,
            true,
        );
        let fit = cascade_matrices(&input);
        let bounds = cascade_slice_boundaries(input.near, 140.0);
        assert!((fit.splits[SHADOW_CASCADES - 1] - 140.0).abs() < 1e-4);
        for w in fit.splits.windows(2) {
            assert!(w[0] < w[1], "分割带必须升序: {:?}", fit.splits);
        }
        for c in 0..SHADOW_CASCADES {
            for &d in &[bounds[c], bounds[c + 1]] {
                let z = (input.near / d.max(input.near)).min(1.0);
                for &x in &[-1.0_f32, 1.0] {
                    for &y in &[-1.0_f32, 1.0] {
                        let p = inv_vp * Vec4::new(x, y, z, 1.0);
                        let ndc = project(&fit.cascades[c].view_proj, p.truncate() / p.w);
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
            assert!(fit.cascades[c].texel_world > 0.0 && fit.cascades[c].inv_span > 0.0);
        }
    }

    #[test]
    fn large_scene_rotation_and_translation_zero_shimmer() {
        // 模拟 Emerald Square 350 m 大场景：任意旋转 + 平移下 texel_world 严格恒等且相位零漂移
        let light = Vec3::new(0.4, 0.8, -0.3).normalize();
        let big_aabb = Some((Vec3::new(-180.0, -5.0, -180.0), Vec3::new(180.0, 65.0, 180.0)));
        let (base_in, _) = camera_input(Vec3::new(0.0, 3.0, 0.0), Quat::IDENTITY, light, big_aabb, true);
        let base = cascade_matrices(&base_in);

        let phase = |v: f32, size: f32| {
            let t = (v + 1.0) * 0.5 * size;
            t - t.floor()
        };

        for step in 0..36 {
            let yaw = step as f32 * 0.174_532_9;
            let pitch = ((step % 5) as f32 - 2.0) * 0.15;
            let pos = Vec3::new(step as f32 * 0.73, 3.0 + (step % 3) as f32 * 0.41, -(step as f32) * 0.59);
            let rot = Quat::from_euler(bevy::math::EulerRot::YXZ, yaw, pitch, 0.0);
            let (inp, _) = camera_input(pos, rot, light, big_aabb, true);
            let cur = cascade_matrices(&inp);
            for c in 0..SHADOW_CASCADES {
                assert_eq!(
                    base.cascades[c].texel_world, cur.cascades[c].texel_world,
                    "step {step} 级联 {c} texel_world 必须严格恒等"
                );
                assert_eq!(base.splits[c], cur.splits[c]);
                let world = Vec3::new(1.23, 0.5, -4.56);
                let na = project(&base.cascades[c].view_proj, world);
                let nb = project(&cur.cascades[c].view_proj, world);
                let sz = inp.map_sizes[c] as f32;
                for (pa, pb) in [
                    (phase(na.x, sz), phase(nb.x, sz)),
                    (phase(na.y, sz), phase(nb.y, sz)),
                ] {
                    let diff = (pa - pb).abs();
                    assert!(
                        diff.min(1.0 - diff) < 1e-3,
                        "step {step} 级联 {c} texel 相位漂移: {pa} vs {pb}"
                    );
                }
            }
        }
    }

    #[test]
    fn depth_clamp_keeps_tall_caster_in_cull_planes_with_tight_span() {
        let aabb = Some((Vec3::new(-150.0, 0.0, -150.0), Vec3::new(150.0, 120.0, 150.0)));
        let (inp, _) = camera_input(Vec3::new(0.0, 1.7, 0.0), Quat::IDENTITY, Vec3::Y, aabb, true);
        let fit = cascade_matrices(&inp);
        let c0_span = 1.0 / fit.cascades[0].inv_span;
        // 深度盒不再拉到 120 m 场景全高，c0 保持紧致（高精度）
        assert!(c0_span < 50.0, "c0 深度盒应紧致，实际 {c0_span} m");
        // 但位于 100 m 高空的屋顶投射体仍通过 c0 剔除六平面（进入光栅器后由 depthClamp 钳至 z=1.0）
        assert!(
            aabb_visible(
                &fit.cascades[0].cull_planes,
                Vec3::new(-1.0, 95.0, -4.0),
                Vec3::new(1.0, 105.0, -2.0),
            ),
            "高空投射体不得被 c0 近太阳面剔除"
        );
    }

    #[test]
    fn c0_extends_into_mid_near_field_with_balanced_cascade_ratios() {
        let bounds = cascade_slice_boundaries(0.1, 200.0);
        assert!((bounds[0] - 0.1).abs() < 1e-6, "c0 必须向下覆盖真实 camera.near");
        assert!(
            (16.0..=22.0).contains(&bounds[1]),
            "默认中档 200 m 下 c0 应落在 16~22 m，实际 {}",
            bounds[1]
        );
        assert!((bounds[4] - 200.0).abs() < 1e-4);
        for w in bounds[1..].windows(2) {
            let ratio = w[1] / w[0];
            assert!(
                ratio < 2.5,
                "相邻级联倍率应均匀（<2.5×），实际 {ratio:.2}×: {bounds:?}"
            );
        }
    }
}
