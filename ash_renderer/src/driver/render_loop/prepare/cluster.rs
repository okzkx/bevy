//! 光源分簇的帧侧单元：取用束（`ClusterInput`）、场景 ECS `PointLight`/`SpotLight` 同步，
//! 以及帧槽 UBO / 光源脏行写入。

use std::collections::{HashMap, HashSet};

use ash::vk;
use bevy::light::{PointLight, SpotLight};
use bevy::{ecs::system::SystemParam, prelude::*};

use crate::{
    common::error_syntax::ResultTierExt,
    render::{
        pack_cluster_uniforms, ClusterBuildDraw, LightRecord, LightingGpu, Prepared, SpotLightDesc,
    },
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
            let pos = tf.translation().to_array();
            let linear = LinearRgba::from(light.color);
            let record = LightRecord::point(
                pos,
                light.range,
                [linear.red, linear.green, linear.blue],
                light.intensity * INV_FOUR_PI,
                light.shadow_maps_enabled,
            );
            seen.insert(entity);
            sync_one_light(clusters, &mut self.synced, entity, record);
        }

        for (entity, tf, light) in self.spot_lights.iter() {
            if light.range <= 0.0 || light.intensity <= 0.0 {
                continue;
            }
            let pos = tf.translation().to_array();
            let dir = tf.forward().as_vec3().normalize_or(Vec3::NEG_Y).to_array();
            let linear = LinearRgba::from(light.color);
            let record = LightRecord::spot(SpotLightDesc {
                pos,
                radius: light.range,
                color: [linear.red, linear.green, linear.blue],
                intensity: light.intensity * INV_FOUR_PI,
                dir,
                inner_angle: light.inner_angle,
                outer_angle: light.outer_angle,
                shadow: light.shadow_maps_enabled,
            });
            seen.insert(entity);
            sync_one_light(clusters, &mut self.synced, entity, record);
        }

        let removed: Vec<(Entity, u32)> = self
            .synced
            .iter()
            .filter(|(e, _)| !seen.contains(*e))
            .map(|(e, s)| (*e, *s))
            .collect();
        for (entity, slot) in removed {
            let _ = clusters.remove_light(slot);
            self.synced.remove(&entity);
        }
    }

    /// 同步 ECS 场景灯，写本帧槽的 cluster 均匀数据和光源常驻表脏行。调用时该槽 fence 已等过。
    pub(in crate::driver) fn write_slot(
        &mut self,
        slot: usize,
        view: &FrameView,
        extent: vk::Extent2D,
    ) -> Result<(), BevyError> {
        self.sync_ecs_lights();
        let clusters = self.gpu.clusters_mut();
        let cluster_uniform = pack_cluster_uniforms(
            &view.view_proj,
            &view.inv_view_proj,
            extent,
            clusters.grid(),
            clusters.light_count(),
        );
        clusters
            .uniform(slot)
            .write(0, &cluster_uniform)
            .or_fatal("cluster 均匀数据写失败，渲染链无法继续")?;
        clusters
            .write_light_dirty(slot)
            .or_fatal("光源常驻表脏行写失败，渲染链无法继续")
    }
}

fn sync_one_light(
    clusters: &mut crate::render::LightClusterTable,
    synced: &mut HashMap<Entity, u32>,
    entity: Entity,
    record: LightRecord,
) {
    if let Some(&slot) = synced.get(&entity) {
        if clusters.light_record(slot) != Some(record) {
            let _ = clusters.update_light(slot, record);
        }
    } else if let Ok(slot) = clusters.spawn_light(record) {
        synced.insert(entity, slot);
    }
}

/// cluster_build 录制输入与自报追踪。
pub(in crate::driver) fn create_cluster_build_draw(
    cluster: &ClusterInput<'_, '_>,
    count: u32,
) -> Prepared<ClusterBuildDraw> {
    cluster.gpu.prepare_cluster_build(count)
}
