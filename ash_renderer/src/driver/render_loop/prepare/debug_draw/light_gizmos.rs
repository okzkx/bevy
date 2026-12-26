//! 光源 Gizmo 与自发光面光源 3D 线框 / 2D 徽标收集：
//! - 缓存静态帧的自发光面光源清单（[`EmissiveGizmoCache`]），避免每帧全量扫描数千账本行；
//! - 收集方向光实体、常驻局部点/聚光灯与功率筛选后的自发光面光源，并在选中光源时强制高亮显示衰减范围。

use bevy::prelude::*;

use crate::{
    common::material::AshMaterial,
    driver::{drawlist::resident_mesh_slot, view::LightQuery},
    render::{
        debug_draw_prep::{
            estimate_emissive_power, filter_emissive_by_power, light_tint_srgb,
            resolve_directional_anchor, DebugLineBuilder, DebugLineVertex, DirectionalGizmoDesc,
            EmissiveAreaLight,
        },
        instance_abi::conservative_world_aabb,
        LightClusterTable, LightGizmoKind, LightGizmoMarker, LightGizmoSettings, MeshPool,
        LIGHT_TYPE_SPOT,
    },
    scene::{InstanceLedger, LodGroups},
};

/// 自发光面光源聚合缓存：静态帧且材质容器未变更时复用已排序结果，避免每帧扫描数千账本行。
#[derive(Default)]
pub(in crate::driver) struct EmissiveGizmoCache {
    items: Vec<EmissiveAreaLight>,
    last_ledger_len: usize,
    last_live_count: usize,
    valid: bool,
}

impl EmissiveGizmoCache {
    /// 整场景卸载后清空旧场自发光面光源缓存。
    pub(in crate::driver) fn invalidate(&mut self) {
        self.items.clear();
        self.last_ledger_len = 0;
        self.last_live_count = 0;
        self.valid = false;
    }

    fn get_or_update(
        &mut self,
        ledger: &InstanceLedger,
        pool: &MeshPool,
        lod_groups: &LodGroups,
        std_materials: &Assets<AshMaterial>,
        scene_clean: bool,
        materials_changed: bool,
    ) -> &[EmissiveAreaLight] {
        let live_count = ledger.assembly_view().slots.len();
        if self.valid
            && scene_clean
            && !materials_changed
            && self.last_ledger_len == ledger.len()
            && self.last_live_count == live_count
        {
            return &self.items;
        }
        self.items.clear();
        for (entity, row) in ledger.rows() {
            let Some(material) = std_materials.get(row.material.id()) else {
                continue;
            };
            let em = material.emissive;
            let em_rgb = [em.red, em.green, em.blue];
            if em_rgb[0].max(em_rgb[1]).max(em_rgb[2]) <= 1e-4 {
                continue;
            }
            let Some(mesh_slot) = resident_mesh_slot(pool, lod_groups, row.mesh.id()) else {
                continue;
            };
            let (wmin_arr, wmax_arr) =
                conservative_world_aabb(&row.model, mesh_slot.local_aabb.0, mesh_slot.local_aabb.1);
            let wmin = Vec3::from_array(wmin_arr);
            let wmax = Vec3::from_array(wmax_arr);
            let extents = (wmax - wmin).abs();
            let power =
                estimate_emissive_power(em_rgb, extents, material.emissive_texture.is_some());
            if power <= 0.0 {
                continue;
            }
            self.items.push(EmissiveAreaLight {
                entity,
                wmin,
                wmax,
                center: (wmin + wmax) * 0.5,
                extents,
                color_linear: em_rgb,
                power,
            });
        }
        // 按估算辐射功率降序：优先绘制最强主力灯板，顶点上限触发时低功率微饰灯自然靠后。
        self.items.sort_by(|a, b| {
            b.power
                .total_cmp(&a.power)
                .then_with(|| a.entity.cmp(&b.entity))
        });
        self.last_ledger_len = ledger.len();
        self.last_live_count = live_count;
        self.valid = true;
        &self.items
    }
}

/// 光源 Gizmo 单帧收集输入。
pub(super) struct LightGizmoCollectArgs<'a, 'w, 's> {
    pub(super) settings: LightGizmoSettings,
    pub(super) gizmo_master: bool,
    pub(super) selected_entity: Option<Entity>,
    pub(super) selected_light_slot: Option<u32>,
    pub(super) scene_aabb: Option<(Vec3, Vec3)>,
    pub(super) scene_clean: bool,
    pub(super) ledger: &'a InstanceLedger,
    pub(super) pool: &'a MeshPool,
    pub(super) lod_groups: &'a LodGroups,
    pub(super) std_materials: &'a Res<'w, Assets<AshMaterial>>,
    pub(super) directional_lights: &'a LightQuery<'w, 's>,
    pub(super) clusters: &'a LightClusterTable,
    pub(super) entity_for_light_slot: &'a dyn Fn(u32) -> Option<Entity>,
    pub(super) emissive_cache: &'a mut EmissiveGizmoCache,
}

/// 光源 Gizmo 收集统计与 2D 徽标列表（3D 线框顶点直接写入复用 `scratch` 缓冲）。
pub(super) struct LightGizmoCollected {
    pub(super) markers: Vec<LightGizmoMarker>,
    pub(super) directional_count: u32,
    pub(super) point_count: u32,
    pub(super) spot_count: u32,
    pub(super) emissive_total: u32,
    pub(super) emissive_shown: u32,
    pub(super) emissive_max_power: f32,
    pub(super) line_segments: u32,
    pub(super) line_vertices: u32,
    pub(super) truncated: bool,
}

/// 收集方向光、局部灯与自发光面光源的 3D 线框顶点和 2D 徽标数据。
pub(super) fn collect_light_gizmos(
    args: LightGizmoCollectArgs<'_, '_, '_>,
    scratch: &mut Vec<DebugLineVertex>,
) -> LightGizmoCollected {
    let LightGizmoCollectArgs {
        settings,
        gizmo_master,
        selected_entity,
        selected_light_slot,
        scene_aabb,
        scene_clean,
        ledger,
        pool,
        lod_groups,
        std_materials,
        directional_lights,
        clusters,
        entity_for_light_slot,
        emissive_cache,
    } = args;

    let mut builder = DebugLineBuilder::new(scratch);
    let mut markers = Vec::new();
    let mut directional_count = 0u32;
    let mut point_count = 0u32;
    let mut spot_count = 0u32;
    let mut emissive_total = 0u32;
    let mut emissive_shown = 0u32;
    let mut emissive_max_power = 0.0f32;

    for (entity, tf, light) in directional_lights.iter() {
        let is_selected = selected_entity == Some(entity);
        if !(gizmo_master && settings.show_directional) && !is_selected {
            continue;
        }
        directional_count += 1;
        let (anchor, scale) = resolve_directional_anchor(tf.translation(), scene_aabb);
        let linear = LinearRgba::from(light.color);
        let rgb = [linear.red, linear.green, linear.blue];
        builder.push_directional_light(DirectionalGizmoDesc {
            anchor,
            dir_to_light: *tf.back(),
            color: rgb,
            scale,
            highlighted: is_selected,
        });
        if (gizmo_master && settings.show_badges) || is_selected {
            let tint = light_tint_srgb(rgb, [255, 220, 110], 255);
            markers.push(LightGizmoMarker {
                kind: LightGizmoKind::Directional,
                world_pos: anchor,
                color_srgb: [tint[0], tint[1], tint[2]],
                entity: Some(entity),
                light_slot: None,
                importance: 1.0e9,
                range_hint: scale * 8.0,
                highlighted: is_selected,
            });
        }
    }

    for light_slot in clusters.active_light_slots() {
        let Some(record) = clusters.light_record(light_slot) else {
            continue;
        };
        let is_spot = record.light_type() == LIGHT_TYPE_SPOT;
        let light_entity = entity_for_light_slot(light_slot);
        let is_selected = selected_light_slot == Some(light_slot)
            || (selected_entity.is_some() && selected_entity == light_entity);
        let category_on = gizmo_master
            && if is_spot {
                settings.show_spot
            } else {
                settings.show_point
            };
        if !category_on && !is_selected {
            continue;
        }
        if is_spot {
            spot_count += 1;
        } else {
            point_count += 1;
        }
        // 选中光源时强制展示其衰减范围球/光锥与高亮线框，直观核对照射范围。
        let show_range = settings.show_range || is_selected;
        builder.push_local_light(&record, show_range, is_selected);
        if (gizmo_master && settings.show_badges) || is_selected {
            let rgb = [
                record.color_intensity[0],
                record.color_intensity[1],
                record.color_intensity[2],
            ];
            let fallback = if is_spot {
                [120, 225, 255]
            } else {
                [255, 224, 120]
            };
            let tint = light_tint_srgb(rgb, fallback, 255);
            markers.push(LightGizmoMarker {
                kind: if is_spot {
                    LightGizmoKind::Spot
                } else {
                    LightGizmoKind::Point
                },
                world_pos: Vec3::new(
                    record.pos_radius[0],
                    record.pos_radius[1],
                    record.pos_radius[2],
                ),
                color_srgb: [tint[0], tint[1], tint[2]],
                entity: light_entity,
                light_slot: Some(light_slot),
                importance: record.color_intensity[3].max(1.0) * record.pos_radius[3].max(1.0),
                range_hint: record.pos_radius[3].max(1.0),
                highlighted: is_selected,
            });
        }
    }

    if gizmo_master && settings.show_emissive {
        let all_emissive = emissive_cache.get_or_update(
            ledger,
            pool,
            lod_groups,
            std_materials.as_ref(),
            scene_clean,
            std_materials.is_changed(),
        );
        emissive_total = all_emissive.len() as u32;
        let (max_p, _thr, shown) = filter_emissive_by_power(
            all_emissive,
            settings.emissive_power_threshold_ratio,
            settings.emissive_min_power,
        );
        emissive_max_power = max_p;
        emissive_shown = shown.len() as u32;
        for item in shown {
            let is_selected = selected_entity == Some(item.entity);
            builder.push_emissive_area(item.wmin, item.wmax, item.color_linear, is_selected);
            if (gizmo_master && settings.show_badges) || is_selected {
                let tint = light_tint_srgb(item.color_linear, [255, 200, 120], 255);
                markers.push(LightGizmoMarker {
                    kind: LightGizmoKind::Emissive,
                    world_pos: item.center,
                    color_srgb: [tint[0], tint[1], tint[2]],
                    entity: Some(item.entity),
                    light_slot: None,
                    importance: item.power,
                    range_hint: item.extents.length().max(0.5),
                    highlighted: is_selected,
                });
            }
        }
    }

    LightGizmoCollected {
        markers,
        directional_count,
        point_count,
        spot_count,
        emissive_total,
        emissive_shown,
        emissive_max_power,
        line_segments: builder.segment_count(),
        line_vertices: builder.vertex_count(),
        truncated: builder.truncated(),
    }
}
