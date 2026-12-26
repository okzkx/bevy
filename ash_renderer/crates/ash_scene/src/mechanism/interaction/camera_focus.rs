//! 相机聚焦选中目标（快捷键 `F`、实体树按钮与 BRP 共用）：
//! - 对带网格的实体或父节点整棵子树，聚合常驻 `MeshPool` 局部包围盒的世界 AABB，
//!   按相机垂直 FOV 计算合理视距（兼顾超大建筑与极小摆件，不裁切不贴脸）；
//! - 对无网格光源/空节点或纯 BRP 局部灯槽，聚焦到世界位置并按照射半径/默认尺度定距。

use std::collections::HashSet;

use bevy::{
    camera::{Camera, Projection},
    math::ops,
    prelude::*,
};

use ash_render_core::{instance_abi::conservative_world_aabb, LocalLightLookupHook, MeshPool};
use crate::mechanism::assets::{InstanceLedger, LodGroups};

use super::camera_orbit::{CameraOrbit, MAX_ORBIT_RADIUS, MIN_ORBIT_RADIUS};
use super::selection::SelectedEntity;

/// 相机无透视投影时的默认垂直 FOV（45°）。
const DEFAULT_FOV_Y: f32 = std::f32::consts::FRAC_PI_4;
/// 聚焦时为目标外接球留出的构图边距倍数（1.45× 保证物体四周留白舒适）。
const FOCUS_FIT_PADDING: f32 = 1.45;
/// 极小或点状目标（如纯光源/空节点）的保底包围球半径（米）。
const MIN_FOCUS_SPHERE_RADIUS: f32 = 0.25;

/// 跨帧相机聚焦请求（由快捷键 `F` 或实体树「聚焦相机」按钮置位，系统即时消费）。
#[derive(Resource, Default, Debug)]
pub struct CameraFocusRequest {
    pending: bool,
}

impl CameraFocusRequest {
    pub fn request(&mut self) {
        self.pending = true;
    }

    pub fn take(&mut self) -> bool {
        std::mem::take(&mut self.pending)
    }
}

/// 按目标世界 AABB 与当前相机姿态计算聚焦后的轨道参数（保持当前 `yaw` / `pitch` 不突变）。
#[must_use]
pub fn compute_focus_orbit(
    current: CameraOrbit,
    aabb_min: Vec3,
    aabb_max: Vec3,
    fov_y: f32,
) -> CameraOrbit {
    let center = (aabb_min + aabb_max) * 0.5;
    let half_extents = ((aabb_max - aabb_min) * 0.5).abs();
    let sphere_radius = half_extents.length().max(MIN_FOCUS_SPHERE_RADIUS);
    let half_fov = (fov_y * 0.5).clamp(0.1, 1.45);
    let sin_half = ops::sin(half_fov).max(0.1);
    let desired_radius =
        ((sphere_radius / sin_half) * FOCUS_FIT_PADDING).clamp(MIN_ORBIT_RADIUS, MAX_ORBIT_RADIUS);
    CameraOrbit {
        target: center,
        yaw: current.yaw,
        pitch: current.pitch,
        radius: desired_radius,
    }
}

/// 聚焦目标世界包围盒（min, max）。
#[must_use]
pub fn selected_world_aabb(world: &World, selected: &SelectedEntity) -> Option<(Vec3, Vec3)> {
    if let Some(root) = selected.entity() {
        // 1. 优先聚合实体及整棵子树的驻留网格世界 AABB（支持单物体与父容器整组聚焦）
        if let (Some(ledger), Some(pool)) = (
            world.get_resource::<InstanceLedger>(),
            world.get_resource::<MeshPool>(),
        ) && let Some(bounds) = collect_subtree_world_aabb(world, root, ledger, pool)
        {
            return Some(bounds);
        }
        // 2. 无网格实体（光源/空节点）：按 GlobalTransform + 合理参考半径聚焦
        if let Ok(er) = world.get_entity(root)
            && let Some(global) = er.get::<GlobalTransform>()
        {
            let pos = global.translation();
            let half = if let Some(pt) = er.get::<bevy::light::PointLight>() {
                (pt.range * 0.35).clamp(0.6, 8.0)
            } else if let Some(sp) = er.get::<bevy::light::SpotLight>() {
                (sp.range * 0.35).clamp(0.6, 8.0)
            } else {
                1.0
            };
            return Some((pos - Vec3::splat(half), pos + Vec3::splat(half)));
        }
    }
    // 3. 纯 BRP 注入局部灯槽：经驱动层挂入的查询钩子读位置与作用半径
    if let Some(slot) = selected.light_slot()
        && let Some(hook) = world.get_resource::<LocalLightLookupHook>()
        && let Some((pos, radius)) = (hook.0)(world, slot)
    {
        let half = (radius * 0.45).clamp(0.6, 8.0);
        return Some((pos - Vec3::splat(half), pos + Vec3::splat(half)));
    }
    None
}

fn collect_subtree_world_aabb(
    world: &World,
    root: Entity,
    ledger: &InstanceLedger,
    pool: &MeshPool,
) -> Option<(Vec3, Vec3)> {
    let mut stack = vec![root];
    let mut visited = HashSet::new();
    let mut wmin = Vec3::splat(f32::INFINITY);
    let mut wmax = Vec3::splat(f32::NEG_INFINITY);
    let mut found = false;

    let lod_groups = world.get_resource::<LodGroups>();
    while let Some(entity) = stack.pop() {
        if !visited.insert(entity) {
            continue;
        }
        if let Some(row) = ledger.row(entity)
            && let Some(slot) = lod_groups.map_or_else(
                || pool.resident(row.mesh.id()),
                |g| g.resident_mesh_slot(pool, row.mesh.id()),
            )
        {
            let (bmin, bmax) =
                conservative_world_aabb(&row.model, slot.local_aabb.0, slot.local_aabb.1);
            wmin = wmin.min(Vec3::from_array(bmin));
            wmax = wmax.max(Vec3::from_array(bmax));
            found = true;
        }
        if let Ok(er) = world.get_entity(entity)
            && let Some(kids) = er.get::<Children>()
        {
            for child in kids.iter() {
                stack.push(child);
            }
        }
    }

    (found && wmin.is_finite() && wmax.is_finite()).then_some((wmin, wmax))
}

/// 立即把主相机聚焦到当前选中目标（返回是否成功执行了聚焦）。
pub fn focus_camera_on_selection(world: &mut World) -> bool {
    let Some(selected) = world.get_resource::<SelectedEntity>().cloned() else {
        return false;
    };
    let Some((wmin, wmax)) = selected_world_aabb(world, &selected) else {
        return false;
    };
    let mut cameras =
        world.query_filtered::<(&mut Transform, &mut CameraOrbit, &Projection), With<Camera>>();
    let Ok((mut tf, mut orbit, proj)) = cameras.single_mut(world) else {
        return false;
    };
    let fov_y = match proj {
        Projection::Perspective(p) => p.fov,
        _ => DEFAULT_FOV_Y,
    };
    let next = compute_focus_orbit(*orbit, wmin, wmax, fov_y);
    *orbit = next;
    orbit.write_transform(&mut tf);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_focus_orbit_scales_distance_for_tiny_and_large_objects() {
        let base = CameraOrbit {
            target: Vec3::ZERO,
            yaw: 0.7,
            pitch: 0.3,
            radius: 5.0,
        };
        let tiny = compute_focus_orbit(
            base,
            Vec3::new(10.0, 2.0, -3.0) - Vec3::splat(0.02),
            Vec3::new(10.0, 2.0, -3.0) + Vec3::splat(0.02),
            std::f32::consts::FRAC_PI_4,
        );
        assert!((tiny.target - Vec3::new(10.0, 2.0, -3.0)).length() < 1e-4);
        assert_eq!(tiny.yaw, base.yaw);
        assert_eq!(tiny.pitch, base.pitch);
        assert!(tiny.radius >= MIN_ORBIT_RADIUS && tiny.radius < 2.5);

        let huge = compute_focus_orbit(
            base,
            Vec3::new(-30.0, 0.0, -20.0),
            Vec3::new(30.0, 20.0, 20.0),
            std::f32::consts::FRAC_PI_4,
        );
        assert!((huge.target - Vec3::new(0.0, 10.0, 0.0)).length() < 1e-4);
        assert!(huge.radius > 80.0 && huge.radius <= MAX_ORBIT_RADIUS);
    }
}
