//! 场景混合精确拾取编排：硬件 TLAS 单射线（不透明 + 镂空裁切）+ CPU 补测半透明与光源徽标
//! + 无光追自动回退 CPU 两阶段拾取，统一服务交互点击与 BRP `pick_at`。

use bevy::{
    camera::{Camera, Projection},
    prelude::*,
};

use crate::common::material::AshMaterial;

use crate::render::{
    GpuRayPickHook, GpuRayPickOutcome, LightGizmoScreenHits, MeshPool,
};
use crate::scene::mechanism::assets::InstanceLedger;

use super::cpu_pick::{
    pick_cpu_instances, pick_light_badge, screen_ray_from_logical, CpuPickScope,
};
use super::selection::{
    LastScenePick, PickMethod, ScenePickOutcome, ScenePickRequest, SelectedEntity,
};

const PICK_TMAX: f32 = 1.0e5;
const FALLBACK_TMIN: f32 = 0.01;

/// 对当前 World 执行一次完整的场景精确拾取，并按需写回 [`SelectedEntity`] 与 [`LastScenePick`]。
///
/// 混合策略（对应设计决策 D3）：
/// 1. 硬件光追就绪且未设 `force_cpu` 时，先派发 1 条计算线程对 TLAS 发射单射线（精准穿透镂空树叶缝隙）；
/// 2. 同步在 CPU 侧补测被 TLAS 排除的半透明材质实例（若光追不可用则自动退回 CPU 全量两阶段拾取）；
/// 3. 结合 `14.4` 屏幕光源 2D 徽标命中表，在所有有效候选中取离相机最近者；
/// 4. 全部未命中视为点中天空，若 `apply_selection = true` 则清空当前选中。
///
/// # Errors
/// 场景无唯一相机、屏幕坐标无效或硬件单射线拾取失败。
pub fn execute_scene_pick(
    world: &mut World,
    req: ScenePickRequest,
    apply_selection: bool,
) -> Result<ScenePickOutcome, String> {
    let (cam_pos, inv_view_proj, tmin) = read_primary_camera(world)?;
    let (origin, dir) = screen_ray_from_logical(
        req.screen_pos_logical,
        req.viewport_logical,
        cam_pos,
        inv_view_proj,
    )
    .ok_or_else(|| "无法从屏幕坐标与相机矩阵构造有效拾取射线".to_owned())?;

    // 1. 硬件 TLAS 单射线（仅在不强制 CPU 且驱动层已挂入光追拾取钩子时生效）
    let gpu_outcome = if req.force_cpu {
        GpuRayPickOutcome::Unavailable
    } else if let Some(hook) = world.get_resource::<GpuRayPickHook>().copied() {
        (hook.0)(world, origin, dir, tmin, PICK_TMAX).map_err(|e| e.to_string())?
    } else {
        GpuRayPickOutcome::Unavailable
    };

    let mut best_geom: Option<(f32, Entity, Option<u32>, Vec3, PickMethod)> = None;
    let cpu_scope = match gpu_outcome {
        GpuRayPickOutcome::Hit(hit) => {
            if let Some(entity) = world
                .get_resource::<InstanceLedger>()
                .and_then(|ledger| ledger.entity_for_instance_slot(hit.instance_slot))
            {
                best_geom = Some((
                    hit.distance,
                    entity,
                    Some(hit.instance_slot),
                    hit.world_pos,
                    PickMethod::GpuTlas,
                ));
            }
            CpuPickScope::TransparentOnly
        }
        GpuRayPickOutcome::Miss => CpuPickScope::TransparentOnly,
        GpuRayPickOutcome::Unavailable => CpuPickScope::AllInstances,
    };

    // 2. CPU 补测半透明物体，或无光追全量兜底
    let cpu_tmax = best_geom.map_or(PICK_TMAX, |(d, _, _, _, _)| d);
    let cpu_hit = {
        let ledger = world.get_resource::<InstanceLedger>();
        let pool = world.get_resource::<MeshPool>();
        let meshes = world.get_resource::<Assets<Mesh>>();
        let materials = world.get_resource::<Assets<AshMaterial>>();
        ledger.and_then(|l| {
            pick_cpu_instances(
                origin, dir, tmin, cpu_tmax, cpu_scope, l, pool, meshes, materials,
            )
        })
    };
    if let Some(hit) = cpu_hit {
        let method = if cpu_scope == CpuPickScope::TransparentOnly {
            PickMethod::CpuTransparent
        } else {
            PickMethod::CpuFallback
        };
        let replace = best_geom.is_none_or(|(d, _, _, _, _)| hit.distance < d);
        if replace {
            best_geom = Some((
                hit.distance,
                hit.entity,
                hit.instance_slot,
                hit.world_pos,
                method,
            ));
        }
    }

    // 3. 14.4 屏幕光源 2D 徽标命中（仅在徽标可见并有屏幕命中区时参与）
    let badge_hit = world
        .get_resource::<LightGizmoScreenHits>()
        .and_then(|hits| pick_light_badge(req.screen_pos_logical, &hits.targets));

    // 4. 几何与光源徽标按离相机距离仲裁（允许微小偏置避免灯板徽标与自身网格边界抖动）
    let outcome = match (best_geom, badge_hit) {
        (Some((g_dist, g_entity, g_slot, g_pos, g_method)), Some(badge)) => {
            let prefer_badge = badge.distance_m <= g_dist + 0.05
                || (badge.entity.is_some() && badge.entity == Some(g_entity));
            if prefer_badge {
                ScenePickOutcome {
                    hit: true,
                    method: PickMethod::LightBadge,
                    entity: badge.entity,
                    light_slot: badge.light_slot,
                    instance_slot: badge.entity.and_then(|e| {
                        world
                            .get_resource::<InstanceLedger>()
                            .and_then(|l| l.row(e))
                            .and_then(|r| r.instance_slot)
                    }),
                    distance: Some(badge.distance_m),
                    world_pos: Some(badge.world_pos),
                    screen_pos_logical: req.screen_pos_logical,
                    viewport_logical: req.viewport_logical,
                }
            } else {
                ScenePickOutcome {
                    hit: true,
                    method: g_method,
                    entity: Some(g_entity),
                    light_slot: None,
                    instance_slot: g_slot,
                    distance: Some(g_dist),
                    world_pos: Some(g_pos),
                    screen_pos_logical: req.screen_pos_logical,
                    viewport_logical: req.viewport_logical,
                }
            }
        }
        (Some((g_dist, g_entity, g_slot, g_pos, g_method)), None) => ScenePickOutcome {
            hit: true,
            method: g_method,
            entity: Some(g_entity),
            light_slot: None,
            instance_slot: g_slot,
            distance: Some(g_dist),
            world_pos: Some(g_pos),
            screen_pos_logical: req.screen_pos_logical,
            viewport_logical: req.viewport_logical,
        },
        (None, Some(badge)) => ScenePickOutcome {
            hit: true,
            method: PickMethod::LightBadge,
            entity: badge.entity,
            light_slot: badge.light_slot,
            instance_slot: badge.entity.and_then(|e| {
                world
                    .get_resource::<InstanceLedger>()
                    .and_then(|l| l.row(e))
                    .and_then(|r| r.instance_slot)
            }),
            distance: Some(badge.distance_m),
            world_pos: Some(badge.world_pos),
            screen_pos_logical: req.screen_pos_logical,
            viewport_logical: req.viewport_logical,
        },
        (None, None) => ScenePickOutcome {
            hit: false,
            method: PickMethod::Miss,
            entity: None,
            light_slot: None,
            instance_slot: None,
            distance: None,
            world_pos: None,
            screen_pos_logical: req.screen_pos_logical,
            viewport_logical: req.viewport_logical,
        },
    };

    if apply_selection {
        if let Some(mut selected) = world.get_resource_mut::<SelectedEntity>() {
            if let Some(entity) = outcome.entity {
                selected.select_entity(entity, outcome.light_slot, req.source);
            } else if let Some(light_slot) = outcome.light_slot {
                selected.select_light_slot(light_slot, req.source);
            } else {
                selected.clear(req.source);
            }
        }
        if let Some(mut last) = world.get_resource_mut::<LastScenePick>() {
            last.record(outcome.clone());
        }
    }

    Ok(outcome)
}

fn read_primary_camera(world: &mut World) -> Result<(Vec3, Mat4, f32), String> {
    let mut query = world.query_filtered::<(&Projection, &GlobalTransform), With<Camera>>();
    let (projection, global) = query
        .single(world)
        .map_err(|_| "场景缺少唯一主相机，无法计算拾取射线".to_owned())?;
    let view_proj = projection.get_clip_from_view() * global.affine().inverse();
    let inv_view_proj = view_proj.inverse();
    let tmin = match projection {
        Projection::Perspective(p) => p.near.max(1e-4),
        _ => FALLBACK_TMIN,
    };
    Ok((global.translation(), inv_view_proj, tmin))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{project_world_to_logical, LightBadgeHitTarget, LightGizmoKind};
    use crate::scene::mechanism::assets::update_ledger;
    use crate::scene::mechanism::interaction::selection::SelectionSource;

    #[test]
    fn execute_scene_pick_handles_cpu_fallback_badge_and_sky_clear() {
        use crate::common::material::AshMeshMaterial;
        let mut world = World::new();
        let mut meshes = Assets::<Mesh>::default();
        let mut materials = Assets::<AshMaterial>::default();
        let cube = meshes.add(Mesh::from(Cuboid::new(2.0, 2.0, 2.0)));
        let mat = materials.add(AshMaterial::default());
        world.insert_resource(meshes);
        world.insert_resource(materials);
        world.insert_resource(InstanceLedger::default());
        world.insert_resource(SelectedEntity::default());
        world.insert_resource(LastScenePick::default());
        world.insert_resource(LightGizmoScreenHits::default());

        let cam_tf = Transform::from_xyz(0.0, 0.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y);
        let proj = Projection::Perspective(PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_4,
            aspect_ratio: 16.0 / 9.0,
            near: 0.1,
            far: 1000.0,
            ..Default::default()
        });
        let vp = proj.get_clip_from_view() * cam_tf.to_matrix().inverse();
        world.spawn((
            Camera::default(),
            proj,
            cam_tf,
            GlobalTransform::from(cam_tf),
        ));

        let box_entity = world
            .spawn((
                Mesh3d(cube),
                AshMeshMaterial(mat),
                GlobalTransform::from_xyz(0.0, 0.0, 0.0),
            ))
            .id();

        let mut schedule = Schedule::default();
        schedule.add_systems(update_ledger);
        schedule.run(&mut world);

        let viewport = Vec2::new(1280.0, 720.0);
        // 1. 点击画面中央命中立方体（无 Vulkan 时自动退回 CPU 两阶段兜底）
        let hit_box = execute_scene_pick(
            &mut world,
            ScenePickRequest {
                screen_pos_logical: Vec2::new(640.0, 360.0),
                viewport_logical: viewport,
                source: SelectionSource::ViewportPick,
                force_cpu: false,
            },
            true,
        )
        .expect("CPU 兜底拾取应成功");
        assert!(hit_box.hit);
        assert_eq!(hit_box.method, PickMethod::CpuFallback);
        assert_eq!(hit_box.entity, Some(box_entity));
        assert_eq!(
            world.resource::<SelectedEntity>().entity(),
            Some(box_entity)
        );

        // 2. 在立方体前方放置点光 2D 徽标并点击之：应优先命中更近的光源徽标
        let light_pos = Vec3::new(0.0, 0.0, 2.5);
        let badge_pt = project_world_to_logical(light_pos, vp, viewport).unwrap();
        world
            .resource_mut::<LightGizmoScreenHits>()
            .targets
            .push(LightBadgeHitTarget {
                kind: LightGizmoKind::Point,
                screen_pos_pt: badge_pt,
                radius_pt: 12.0,
                world_pos: light_pos,
                distance_m: 3.5,
                entity: None,
                light_slot: Some(7),
            });
        let hit_badge = execute_scene_pick(
            &mut world,
            ScenePickRequest {
                screen_pos_logical: badge_pt,
                viewport_logical: viewport,
                source: SelectionSource::ViewportPick,
                force_cpu: false,
            },
            true,
        )
        .expect("点中光源徽标应成功");
        assert!(hit_badge.hit);
        assert_eq!(hit_badge.method, PickMethod::LightBadge);
        assert_eq!(hit_badge.light_slot, Some(7));
        assert_eq!(world.resource::<SelectedEntity>().light_slot(), Some(7));

        // 3. 点击左上角天空空白处：清空选中
        let miss = execute_scene_pick(
            &mut world,
            ScenePickRequest {
                screen_pos_logical: Vec2::new(20.0, 20.0),
                viewport_logical: viewport,
                source: SelectionSource::ViewportPick,
                force_cpu: false,
            },
            true,
        )
        .expect("点击天空应正常返回 Miss");
        assert!(!miss.hit);
        assert_eq!(miss.method, PickMethod::Miss);
        assert!(world.resource::<SelectedEntity>().is_empty());
    }
}
