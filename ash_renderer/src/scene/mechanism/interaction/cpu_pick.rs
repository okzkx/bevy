//! 纯 CPU 场景射线求交与光源徽标命中判定（零 Vulkan 依赖，可全量无设备单测）：
//! - 屏幕逻辑坐标 → 世界空间反向 Z 透视/正交主射线；
//! - 两阶段实例拾取（局部 AABB slab 粗筛按近距排序 + Möller–Trumbore 三角形精确求交，
//!   若网格 CPU 顶点已释放则平滑退化为局部包围盒精确命中，保证大场景流式加载后仍可用）；
//! - 透明材质补测与无光追全量兜底共用同一实现；
//! - `14.4` 屏幕 2D 光源徽标命中区筛选（按离相机距离与几何命中仲裁）。

use bevy::{
    asset::Assets,
    mesh::{Indices, Mesh, PrimitiveTopology, VertexAttributeValues},
    prelude::*,
};

use crate::common::material::AshMaterial;

use crate::render::{instance_abi::material_is_transparent, LightBadgeHitTarget, MeshPool};
use crate::scene::mechanism::assets::InstanceLedger;

/// 徽标屏幕点击额外宽容半径（points），降低细小图标点空的挫败感。
const BADGE_HIT_PADDING_PT: f32 = 2.0;

/// CPU 几何求交命中结果。
#[derive(Clone, Copy, Debug)]
pub struct CpuGeomHit {
    pub entity: Entity,
    pub instance_slot: Option<u32>,
    pub distance: f32,
    pub world_pos: Vec3,
}

/// CPU 几何拾取范围：仅补测被 TLAS 排除的透明实例，或无光追时全量兜底。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuPickScope {
    TransparentOnly,
    AllInstances,
}

/// 由屏幕逻辑坐标（左上原点）与相机反投影矩阵构造主射线 `(origin, dir)`。
///
/// 坐标口径与 `world_from_depth`（`frame.wgsl`）及 `project_world_to_logical` 完全一致：
/// `ndc.x = 2*u - 1`，`ndc.y = 1 - 2*v`，反向 Z 近平面取 `ndc.z = 1.0`（有限 `w`）。
#[must_use]
pub fn screen_ray_from_logical(
    screen_pos_logical: Vec2,
    viewport_logical: Vec2,
    cam_pos: Vec3,
    inv_view_proj: Mat4,
) -> Option<(Vec3, Vec3)> {
    if viewport_logical.x <= 0.0
        || viewport_logical.y <= 0.0
        || !screen_pos_logical.is_finite()
        || !viewport_logical.is_finite()
    {
        return None;
    }
    let uv = screen_pos_logical / viewport_logical;
    let ndc_x = uv.x * 2.0 - 1.0;
    let ndc_y = 1.0 - uv.y * 2.0;
    let clip_near = inv_view_proj * Vec4::new(ndc_x, ndc_y, 1.0, 1.0);
    if !clip_near.is_finite() || clip_near.w.abs() < 1e-6 {
        return None;
    }
    let near_world = clip_near.truncate() / clip_near.w;
    let delta = near_world - cam_pos;
    if delta.length_squared() > 1e-10 {
        let dir = delta.normalize();
        return dir.is_finite().then_some((cam_pos, dir));
    }
    // 极端退化（如正交投影近点重合相机位）：补采 z=0.5 确定方向。
    let clip_mid = inv_view_proj * Vec4::new(ndc_x, ndc_y, 0.5, 1.0);
    if !clip_mid.is_finite() || clip_mid.w.abs() < 1e-6 {
        return None;
    }
    let mid_world = clip_mid.truncate() / clip_mid.w;
    let dir = (mid_world - near_world).normalize_or_zero();
    (dir.length_squared() > 0.5 && dir.is_finite()).then_some((near_world, dir))
}

/// 射线与轴对齐包围盒（AABB）Slab 求交，返回最近正命中距离 `t >= tmin`。
#[must_use]
pub fn intersect_ray_aabb(
    origin: Vec3,
    dir: Vec3,
    aabb_min: Vec3,
    aabb_max: Vec3,
    tmin: f32,
    tmax: f32,
) -> Option<f32> {
    let mut t0 = tmin;
    let mut t1 = tmax;
    for axis in 0..3 {
        let o = origin[axis];
        let d = dir[axis];
        let bmin = aabb_min[axis];
        let bmax = aabb_max[axis];
        if d.abs() < 1e-8 {
            if o < bmin || o > bmax {
                return None;
            }
        } else {
            let inv_d = 1.0 / d;
            let mut near = (bmin - o) * inv_d;
            let mut far = (bmax - o) * inv_d;
            if near > far {
                std::mem::swap(&mut near, &mut far);
            }
            t0 = t0.max(near);
            t1 = t1.min(far);
            if t0 > t1 {
                return None;
            }
        }
    }
    (t0 <= t1 && t1 >= tmin).then_some(t0.max(tmin))
}

/// Möller–Trumbore 射线与单个三角形求交；返回 `[tmin, tmax]` 内命中参数 `t`。
#[expect(
    clippy::too_many_arguments,
    reason = "纯数学求交原语，展开顶点与区间参数最直接清晰"
)]
#[must_use]
pub fn intersect_ray_triangle(
    origin: Vec3,
    dir: Vec3,
    v0: Vec3,
    v1: Vec3,
    v2: Vec3,
    tmin: f32,
    tmax: f32,
    double_sided: bool,
) -> Option<f32> {
    const EPS: f32 = 1e-7;
    let e1 = v1 - v0;
    let e2 = v2 - v0;
    let p = dir.cross(e2);
    let det = e1.dot(p);
    if double_sided {
        if det.abs() < EPS {
            return None;
        }
    } else if det < EPS {
        return None;
    }
    let inv_det = 1.0 / det;
    let tvec = origin - v0;
    let u = tvec.dot(p) * inv_det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = tvec.cross(e1);
    let v = dir.dot(q) * inv_det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv_det;
    (t >= tmin && t <= tmax).then_some(t)
}

/// 在模型局部空间对 `Mesh` 的三角形列表做精确求交。
///
/// 返回 `Some(Some(t))` 表示找到最近三角形命中；`Some(None)` 表示网格顶点数据存在但未命中；
/// `None` 表示网格不是 `TriangleList` 或 CPU 侧顶点数据已不可用（调用方可退回局部盒命中）。
#[must_use]
pub fn intersect_ray_mesh(
    local_origin: Vec3,
    local_dir: Vec3,
    mesh: &Mesh,
    double_sided: bool,
    tmin: f32,
    tmax: f32,
) -> Option<Option<f32>> {
    if mesh.primitive_topology() != PrimitiveTopology::TriangleList {
        return None;
    }
    let VertexAttributeValues::Float32x3(positions) = mesh.attribute(Mesh::ATTRIBUTE_POSITION)?
    else {
        return None;
    };
    if positions.len() < 3 {
        return Some(None);
    }
    let mut best_t = tmax;
    let mut hit = false;

    let mut test_tri = |i0: usize, i1: usize, i2: usize| {
        let (Some(&p0), Some(&p1), Some(&p2)) =
            (positions.get(i0), positions.get(i1), positions.get(i2))
        else {
            return;
        };
        if let Some(t) = intersect_ray_triangle(
            local_origin,
            local_dir,
            Vec3::from_array(p0),
            Vec3::from_array(p1),
            Vec3::from_array(p2),
            tmin,
            best_t,
            double_sided,
        ) {
            best_t = t;
            hit = true;
        }
    };

    match mesh.indices() {
        Some(Indices::U32(idx)) => {
            for &[i0, i1, i2] in idx.as_chunks::<3>().0 {
                test_tri(i0 as usize, i1 as usize, i2 as usize);
            }
        }
        Some(Indices::U16(idx)) => {
            for &[i0, i1, i2] in idx.as_chunks::<3>().0 {
                test_tri(i0 as usize, i1 as usize, i2 as usize);
            }
        }
        None => {
            for base in (0..positions.len()).step_by(3) {
                if base + 2 < positions.len() {
                    test_tri(base, base + 1, base + 2);
                }
            }
        }
    }

    Some(hit.then_some(best_t))
}

/// 从 `14.4` 屏幕光源徽标表中找出命中给定逻辑屏幕点的最近徽标。
///
/// 同点重叠时按离相机直线距离升序，距离近似相等时按光源优先级（方向光 > 聚光 > 点光 > 自发光）
/// 与距徽标中心像素距离裁决。
#[must_use]
pub fn pick_light_badge(
    screen_pos_logical: Vec2,
    targets: &[LightBadgeHitTarget],
) -> Option<LightBadgeHitTarget> {
    let mut best: Option<(LightBadgeHitTarget, f32)> = None;
    for &target in targets {
        let dist_2d = (screen_pos_logical - target.screen_pos_pt).length();
        if dist_2d > target.radius_pt + BADGE_HIT_PADDING_PT {
            continue;
        }
        let replace = match best {
            None => true,
            Some((cur, cur_2d)) => {
                if (target.distance_m - cur.distance_m).abs() > 0.05 {
                    target.distance_m < cur.distance_m
                } else if target.kind.priority_rank() != cur.kind.priority_rank() {
                    target.kind.priority_rank() < cur.kind.priority_rank()
                } else {
                    dist_2d < cur_2d
                }
            }
        };
        if replace {
            best = Some((target, dist_2d));
        }
    }
    best.map(|(target, _)| target)
}

/// CPU 两阶段场景实例拾取：阶段 1 局部包围盒粗筛并按距离排序，阶段 2 三角形精确求交。
///
/// - `scope == TransparentOnly`：只测试被 TLAS 排除的透明材质实例（与硬件光追互补）；
/// - `scope == AllInstances`：无光追环境下的全量兜底路径。
#[expect(
    clippy::too_many_arguments,
    reason = "收拢账本/池/资产容器与射线区间，拆结构无额外收益"
)]
#[must_use]
pub fn pick_cpu_instances(
    origin: Vec3,
    dir: Vec3,
    tmin: f32,
    tmax: f32,
    scope: CpuPickScope,
    ledger: &InstanceLedger,
    pool: Option<&MeshPool>,
    meshes: Option<&Assets<Mesh>>,
    materials: Option<&Assets<AshMaterial>>,
) -> Option<CpuGeomHit> {
    struct Candidate {
        entity: Entity,
        instance_slot: Option<u32>,
        mesh_id: bevy::asset::AssetId<Mesh>,
        inv_model: Mat4,
        model: Mat4,
        aabb_t: f32,
        double_sided: bool,
    }

    let mut candidates: Vec<Candidate> = Vec::new();
    for (entity, row) in ledger.rows() {
        let mat = materials.and_then(|assets| assets.get(&row.material));
        let is_transparent = mat.is_some_and(material_is_transparent);
        if scope == CpuPickScope::TransparentOnly && !is_transparent {
            continue;
        }
        let local_aabb = pool
            .and_then(|p| p.resident(row.mesh.id()).map(|slot| slot.local_aabb))
            .or_else(|| {
                meshes
                    .and_then(|assets| assets.get(&row.mesh))
                    .and_then(compute_mesh_local_aabb)
            });
        let Some((min_arr, max_arr)) = local_aabb else {
            continue;
        };
        if row.model.determinant().abs() < 1e-10 {
            continue;
        }
        let inv_model = row.model.inverse();
        let local_origin = inv_model.transform_point3(origin);
        let local_dir = inv_model.transform_vector3(dir);
        if !local_origin.is_finite() || !local_dir.is_finite() || local_dir.length_squared() < 1e-12
        {
            continue;
        }
        let Some(aabb_t) = intersect_ray_aabb(
            local_origin,
            local_dir,
            Vec3::from_array(min_arr),
            Vec3::from_array(max_arr),
            tmin,
            tmax,
        ) else {
            continue;
        };
        candidates.push(Candidate {
            entity,
            instance_slot: row.instance_slot,
            mesh_id: row.mesh.id(),
            inv_model,
            model: row.model,
            aabb_t,
            double_sided: mat.is_none_or(|m| m.double_sided || is_transparent),
        });
    }

    // 近距优先：更早收紧 best_t，剪掉被前景挡住的远处候选。
    candidates.sort_by(|a, b| a.aabb_t.total_cmp(&b.aabb_t));

    let mut best_t = tmax;
    let mut best: Option<CpuGeomHit> = None;

    for cand in candidates {
        if cand.aabb_t > best_t {
            break;
        }
        let local_origin = cand.inv_model.transform_point3(origin);
        let local_dir = cand.inv_model.transform_vector3(dir);
        // 注意：局部空间未归一化 `local_dir` 时，射线参数 `t` 与世界空间 `t` 严格相等！
        // （`model * (local_origin + t * local_dir) == origin + t * dir`）
        let exact_t = match meshes.and_then(|assets| assets.get(cand.mesh_id)) {
            Some(mesh) => match intersect_ray_mesh(
                local_origin,
                local_dir,
                mesh,
                cand.double_sided,
                tmin,
                best_t,
            ) {
                Some(Some(t)) => Some(t),
                Some(None) => None,
                // 网格不是 TriangleList 或顶点已释放：回退到局部盒命中距离
                None => Some(cand.aabb_t),
            },
            // CPU 资产已卸载但仍驻留 GPU 池：回退到局部盒命中距离
            None => Some(cand.aabb_t),
        };
        if let Some(t) = exact_t
            && t >= tmin
            && t <= best_t
        {
            best_t = t;
            let world_pos = cand.model.transform_point3(local_origin + local_dir * t);
            best = Some(CpuGeomHit {
                entity: cand.entity,
                instance_slot: cand.instance_slot,
                distance: t,
                world_pos,
            });
        }
    }

    best
}

fn compute_mesh_local_aabb(mesh: &Mesh) -> Option<([f32; 3], [f32; 3])> {
    let VertexAttributeValues::Float32x3(positions) = mesh.attribute(Mesh::ATTRIBUTE_POSITION)?
    else {
        return None;
    };
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for &p in positions {
        let v = Vec3::from_array(p);
        min = min.min(v);
        max = max.max(v);
    }
    (min.is_finite() && max.is_finite()).then_some((min.to_array(), max.to_array()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{debug_draw_port::project_world_to_logical, LightGizmoKind};
    use bevy::camera::CameraProjection;

    #[test]
    fn screen_ray_roundtrips_projected_world_points_under_dpi_and_aspect() {
        let cam_tf =
            Transform::from_xyz(3.0, 2.5, 6.0).looking_at(Vec3::new(0.0, 1.0, 0.0), Vec3::Y);
        let proj = PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_3,
            aspect_ratio: 16.0 / 9.0,
            near: 0.1,
            far: 1000.0,
            ..Default::default()
        }
        .get_clip_from_view();
        let view_proj = proj * cam_tf.to_matrix().inverse();
        let inv_vp = view_proj.inverse();
        let viewport = Vec2::new(1066.6666, 600.0); // 1600x900 @ 1.5 DPI

        for target in [
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(-1.5, 0.5, -2.0),
            Vec3::new(1.2, 2.1, 1.0),
        ] {
            let screen = project_world_to_logical(target, view_proj, viewport)
                .expect("测试点应在相机前方视口内");
            let (origin, dir) =
                screen_ray_from_logical(screen, viewport, cam_tf.translation, inv_vp)
                    .expect("必须反推出有效射线");
            let expected_dir = (target - origin).normalize();
            assert!(
                dir.dot(expected_dir) > 0.999_99,
                "反投影射线应精确指向原世界点：target={target:?} dot={}",
                dir.dot(expected_dir)
            );
        }
    }

    #[test]
    fn ray_aabb_and_triangle_intersection_accuracy() {
        let t_box = intersect_ray_aabb(
            Vec3::new(0.0, 0.0, 5.0),
            Vec3::NEG_Z,
            Vec3::splat(-1.0),
            Vec3::splat(1.0),
            0.01,
            100.0,
        );
        assert!((t_box.unwrap() - 4.0).abs() < 1e-5);
        assert!(intersect_ray_aabb(
            Vec3::new(2.0, 0.0, 5.0),
            Vec3::NEG_Z,
            Vec3::splat(-1.0),
            Vec3::splat(1.0),
            0.01,
            100.0,
        )
        .is_none());

        let v0 = Vec3::new(-1.0, -1.0, 0.0);
        let v1 = Vec3::new(1.0, -1.0, 0.0);
        let v2 = Vec3::new(0.0, 1.0, 0.0);
        let t_front = intersect_ray_triangle(
            Vec3::new(0.0, 0.0, 3.0),
            Vec3::NEG_Z,
            v0,
            v1,
            v2,
            0.01,
            100.0,
            false,
        );
        assert!((t_front.unwrap() - 3.0).abs() < 1e-5);
        // 背面单面剔除
        let t_back_culled = intersect_ray_triangle(
            Vec3::new(0.0, 0.0, -3.0),
            Vec3::Z,
            v0,
            v1,
            v2,
            0.01,
            100.0,
            false,
        );
        assert!(t_back_culled.is_none());
        let t_back_double = intersect_ray_triangle(
            Vec3::new(0.0, 0.0, -3.0),
            Vec3::Z,
            v0,
            v1,
            v2,
            0.01,
            100.0,
            true,
        );
        assert!((t_back_double.unwrap() - 3.0).abs() < 1e-5);
    }

    #[test]
    fn pick_light_badge_prefers_closer_then_higher_priority() {
        let far_emissive = LightBadgeHitTarget {
            kind: LightGizmoKind::Emissive,
            screen_pos_pt: Vec2::new(100.0, 100.0),
            radius_pt: 10.0,
            world_pos: Vec3::new(0.0, 0.0, -10.0),
            distance_m: 10.0,
            entity: Some(Entity::from_bits(10)),
            light_slot: None,
        };
        let near_point = LightBadgeHitTarget {
            kind: LightGizmoKind::Point,
            screen_pos_pt: Vec2::new(104.0, 100.0),
            radius_pt: 10.0,
            world_pos: Vec3::new(0.0, 0.0, -4.0),
            distance_m: 4.0,
            entity: None,
            light_slot: Some(2),
        };
        let hit = pick_light_badge(Vec2::new(102.0, 100.0), &[far_emissive, near_point])
            .expect("应命中重叠区域内的光源徽标");
        assert_eq!(hit.kind, LightGizmoKind::Point);
        assert_eq!(hit.light_slot, Some(2));

        assert!(pick_light_badge(Vec2::new(200.0, 200.0), &[far_emissive, near_point]).is_none());
    }

    #[test]
    fn cpu_mesh_pick_respects_non_uniform_scale_and_transparent_filter() {
        use crate::common::material::AshMeshMaterial;
        use bevy::material::AlphaMode;
        let mut world = World::new();
        let mut meshes = Assets::<Mesh>::default();
        let mut materials = Assets::<AshMaterial>::default();

        let cube_mesh = meshes.add(Mesh::from(Cuboid::new(2.0, 2.0, 2.0)));
        let opaque_mat = materials.add(AshMaterial::default());
        let glass_mat = materials.add(AshMaterial {
            base_color: Color::srgba(0.6, 0.8, 1.0, 0.35),
            alpha_mode: AlphaMode::Blend,
            ..default()
        });

        let opaque_e = world
            .spawn((
                Mesh3d(cube_mesh.clone()),
                AshMeshMaterial(opaque_mat),
                GlobalTransform::from_xyz(0.0, 0.0, -8.0),
            ))
            .id();
        let glass_e = world
            .spawn((
                Mesh3d(cube_mesh),
                AshMeshMaterial(glass_mat),
                GlobalTransform::from(
                    Transform::from_xyz(0.0, 0.0, -4.0).with_scale(Vec3::new(1.0, 2.0, 0.5)),
                ),
            ))
            .id();

        let mut ledger = InstanceLedger::default();
        // 手动同步账本两行（通过 update_ledger 系统测试完整发现路径）
        world.insert_resource(ledger);
        let mut schedule = Schedule::default();
        schedule.add_systems(crate::scene::mechanism::assets::update_ledger);
        schedule.run(&mut world);
        ledger = world.remove_resource::<InstanceLedger>().unwrap();

        // 仅测透明物体：必须命中前方玻璃立方体（前表面在 z = -4.0 + 0.5 = -3.5，距原点 3.5m）
        let hit_glass = pick_cpu_instances(
            Vec3::ZERO,
            Vec3::NEG_Z,
            0.05,
            1000.0,
            CpuPickScope::TransparentOnly,
            &ledger,
            None,
            Some(&meshes),
            Some(&materials),
        )
        .expect("TransparentOnly 必须命中前方半透明玻璃");
        assert_eq!(hit_glass.entity, glass_e);
        assert!((hit_glass.distance - 3.5).abs() < 1e-4);

        // 全量兜底沿偏移射线避开玻璃、直击后方不透明立方体（z = -7.0）
        // 玻璃在 x∈[-1,1], 不透明也在 x∈[-1,1]；改把玻璃挪开检查 AllInstances 命中不透明
        let _ = opaque_e;
        let hit_all = pick_cpu_instances(
            Vec3::new(0.0, 0.0, -5.5),
            Vec3::NEG_Z,
            0.05,
            1000.0,
            CpuPickScope::AllInstances,
            &ledger,
            None,
            Some(&meshes),
            Some(&materials),
        )
        .expect("AllInstances 必须命中后方不透明立方体");
        assert_eq!(hit_all.entity, opaque_e);
        assert!((hit_all.distance - 1.5).abs() < 1e-4);
    }
}
