//! 光源分簇的帧侧薄壳：提取 Bevy ECS `PointLight`/`SpotLight` 同步进 `LightClusterTable`，
//! 并转发帧槽 UBO / 脏行写入至 [`LightingGpu::write_slot`]。

use std::collections::{HashMap, HashSet};

use ash::vk;
use bevy::light::{PointLight, SpotLight};
use bevy::{ecs::system::SystemParam, prelude::*};

use crate::{
    common::error_syntax::{OnceLog, ResultTierExt},
    render::{ClusterBuildDraw, LightRecord, LightingGpu, Prepared, SpotLightDesc},
};

use crate::driver::view::FrameView;

const INV_FOUR_PI: f32 = 1.0 / (4.0 * std::f32::consts::PI);

/// 光源分簇与延迟光照合成取用束（含 Bevy ECS 点光/聚光同步镜像）。
#[derive(SystemParam)]
pub(in crate::driver) struct ClusterInput<'w, 's> {
    pub(in crate::driver) gpu: ResMut<'w, LightingGpu>,
    point_lights: Query<'w, 's, (Entity, &'static GlobalTransform, &'static PointLight)>,
    spot_lights: Query<'w, 's, (Entity, &'static GlobalTransform, &'static SpotLight)>,
    synced: Local<'s, HashMap<Entity, u32>>,
    warn_sync_err: Local<'s, OnceLog>,
}

impl ClusterInput<'_, '_> {
    /// 将 Bevy ECS 中的 `PointLight` / `SpotLight` 同步至 `LightClusterTable`（不触碰 BRP 手动灯）。
    fn sync_ecs_lights(&mut self) {
        let clusters = self.gpu.clusters_mut();
        let mut seen = HashSet::with_capacity(self.synced.len());

        for (entity, tf, light) in self.point_lights.iter() {
            if light.range <= 0.0 || light.intensity <= 0.0 {
                continue;
            }
            let linear = LinearRgba::from(light.color);
            let record = LightRecord::point(
                tf.translation().to_array(),
                light.range,
                [linear.red, linear.green, linear.blue],
                light.intensity * INV_FOUR_PI,
                light.shadow_maps_enabled,
            );
            seen.insert(entity);
            sync_one_light(
                clusters,
                &mut self.synced,
                &mut self.warn_sync_err,
                entity,
                record,
            );
        }

        for (entity, tf, light) in self.spot_lights.iter() {
            if light.range <= 0.0 || light.intensity <= 0.0 {
                continue;
            }
            let linear = LinearRgba::from(light.color);
            let record = LightRecord::spot(SpotLightDesc {
                pos: tf.translation().to_array(),
                radius: light.range,
                color: [linear.red, linear.green, linear.blue],
                intensity: light.intensity * INV_FOUR_PI,
                dir: tf.forward().as_vec3().normalize_or(Vec3::NEG_Y).to_array(),
                inner_angle: light.inner_angle,
                outer_angle: light.outer_angle,
                shadow: light.shadow_maps_enabled,
            });
            seen.insert(entity);
            sync_one_light(
                clusters,
                &mut self.synced,
                &mut self.warn_sync_err,
                entity,
                record,
            );
        }

        let removed: Vec<(Entity, u32)> = self
            .synced
            .iter()
            .filter(|(e, _)| !seen.contains(*e))
            .map(|(e, s)| (*e, *s))
            .collect();
        for (entity, slot) in removed {
            if let Err(err) = clusters.remove_light(slot) {
                self.warn_sync_err.log(|| {
                    warn!("ECS 光源实体 {entity:?} 回收灯槽 {slot} 失败：{err}");
                });
            }
            self.synced.remove(&entity);
        }
    }

    /// 按常驻灯槽号反查对应的 Bevy ECS 光源实体（BRP 手动灯返回 `None`）。
    #[must_use]
    pub(in crate::driver) fn entity_for_slot(&self, slot: u32) -> Option<Entity> {
        self.synced
            .iter()
            .find_map(|(&entity, &s)| (s == slot).then_some(entity))
    }

    /// 同步 ECS 场景灯，转发本帧槽的 cluster 均匀数据与光源脏行写入（须在 `wait_for_slot` 之后）。
    pub(in crate::driver) fn write_slot(
        &mut self,
        slot: usize,
        view: &FrameView,
        extent: vk::Extent2D,
    ) -> Result<(), BevyError> {
        self.sync_ecs_lights();
        self.gpu
            .write_slot(slot, &view.view_proj, &view.inv_view_proj, extent)
            .or_fatal("cluster 均匀数据或光源常驻表写入失败，渲染链无法继续")
    }
}

fn sync_one_light(
    clusters: &mut crate::render::LightClusterTable,
    synced: &mut HashMap<Entity, u32>,
    warn_sync_err: &mut OnceLog,
    entity: Entity,
    record: LightRecord,
) {
    if let Some(&slot) = synced.get(&entity) {
        if clusters.light_record(slot) != Some(record)
            && let Err(err) = clusters.update_light(slot, record)
        {
            warn_sync_err.log(|| {
                warn!("ECS 光源实体 {entity:?} 更新灯槽 {slot} 失败：{err}");
            });
        }
    } else {
        match clusters.spawn_light(record) {
            Ok(slot) => {
                synced.insert(entity, slot);
            }
            Err(err) => {
                warn_sync_err.log(|| {
                    warn!("ECS 光源实体 {entity:?} 注入常驻灯表失败：{err}");
                });
            }
        }
    }
}

/// `cluster_build` 录制输入与自报追踪。
pub(in crate::driver) fn create_cluster_build_draw(
    cluster: &ClusterInput<'_, '_>,
    count: u32,
) -> Prepared<ClusterBuildDraw> {
    cluster.gpu.prepare_cluster_build(count)
}
