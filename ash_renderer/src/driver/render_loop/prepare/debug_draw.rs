//! 3D 调试线框与光源 Gizmo 帧侧备料：
//! - 收集方向光实体、常驻局部灯表（兼容 ECS 实体灯与 BRP `light_spawn` 注入灯）与自发光面光源；
//! - 自发光列表走 `EmissiveGizmoCache` 静态帧缓存，场景与材质未变时零账本遍历；
//! - 写入 [`DebugDrawGpu`] 动态顶点环、发布 [`LightGizmoMarkerList`] 供 overlay 叠画 2D 徽标，
//!   并同步更新 [`LightGizmoStats`]。总开关关闭时零 GPU 工作、零懒分配。

use ash::vk;
use bevy::{ecs::system::SystemParam, pbr::StandardMaterial, prelude::*};

use crate::{
    common::error_syntax::ResultTierExt,
    driver::view::LightQuery,
    render::{
        conservative_world_aabb, estimate_emissive_power, filter_emissive_by_power,
        light_tint_srgb, resolve_directional_anchor, Context, DebugDrawGpu, DebugLineBuilder,
        DebugLineDraw, DebugLineVertex, DirectionalGizmoDesc, EmissiveAreaLight, LightClusterTable,
        LightGizmoKind, LightGizmoMarker, LightGizmoMarkerList, LightGizmoSettings,
        LightGizmoStats, MeshPool,
    },
    scene::InstanceLedger,
};

const LIGHT_TYPE_SPOT: u32 = 1;

/// 3D 调试线框备料取用束。
#[derive(SystemParam)]
pub(in crate::driver) struct DebugDrawInput<'w> {
    pub(in crate::driver) gpu: ResMut<'w, DebugDrawGpu>,
    pub(in crate::driver) settings: Res<'w, LightGizmoSettings>,
    pub(in crate::driver) stats: ResMut<'w, LightGizmoStats>,
    pub(in crate::driver) markers: ResMut<'w, LightGizmoMarkerList>,
}

/// 自发光面光源聚合缓存：静态帧且材质容器未变更时复用已排序结果，避免每帧扫描数千账本行。
#[derive(Default)]
pub(in crate::driver) struct EmissiveGizmoCache {
    items: Vec<EmissiveAreaLight>,
    last_ledger_len: usize,
    last_live_count: usize,
    valid: bool,
}

impl EmissiveGizmoCache {
    fn get_or_update(
        &mut self,
        ledger: &InstanceLedger,
        pool: &MeshPool,
        std_materials: &Assets<StandardMaterial>,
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
            let Some(mesh_slot) = pool.resident(row.mesh.id()) else {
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
        self.items
            .sort_by(|a, b| b.power.total_cmp(&a.power).then_with(|| a.entity.cmp(&b.entity)));
        self.last_ledger_len = ledger.len();
        self.last_live_count = live_count;
        self.valid = true;
        &self.items
    }
}

/// `prepare_debug_draw` 的输入上下文束。
pub(in crate::driver) struct DebugDrawFrameArgs<'a, 'w, 's> {
    pub(in crate::driver) ctx: &'a Context,
    pub(in crate::driver) slot: usize,
    pub(in crate::driver) extent: vk::Extent2D,
    pub(in crate::driver) scene_aabb: Option<(Vec3, Vec3)>,
    pub(in crate::driver) scene_clean: bool,
    pub(in crate::driver) ledger: &'a InstanceLedger,
    pub(in crate::driver) pool: &'a MeshPool,
    pub(in crate::driver) std_materials: &'a Res<'w, Assets<StandardMaterial>>,
    pub(in crate::driver) directional_lights: &'a LightQuery<'w, 's>,
    pub(in crate::driver) clusters: &'a LightClusterTable,
    pub(in crate::driver) entity_for_light_slot: &'a dyn Fn(u32) -> Option<Entity>,
    pub(in crate::driver) emissive_cache: &'a mut EmissiveGizmoCache,
}

/// 准备本帧 3D 调试线框绘制束（方向光 / 点光源 / 聚光灯 / 自发光面光源）并发布世界标记清单。
pub(in crate::driver) fn prepare_debug_draw(
    input: &mut DebugDrawInput<'_>,
    args: DebugDrawFrameArgs<'_, '_, '_>,
    scratch: &mut Vec<DebugLineVertex>,
) -> Result<Option<DebugLineDraw>, BevyError> {
    let DebugDrawFrameArgs {
        ctx,
        slot,
        extent,
        scene_aabb,
        scene_clean,
        ledger,
        pool,
        std_materials,
        directional_lights,
        clusters,
        entity_for_light_slot,
        emissive_cache,
    } = args;

    let mut settings = *input.settings;
    settings.clamp_all();

    if !settings.any_category_enabled() {
        input.markers.clear();
        let idle = LightGizmoStats {
            gpu_buffer_bytes: input.gpu.gpu_buffer_bytes(),
            ..LightGizmoStats::default()
        };
        if *input.stats != idle {
            *input.stats = idle;
        }
        return Ok(None);
    }

    let mut builder = DebugLineBuilder::new(scratch);
    let mut markers = Vec::new();
    let mut directional_count = 0u32;
    let mut point_count = 0u32;
    let mut spot_count = 0u32;
    let mut emissive_total = 0u32;
    let mut emissive_shown = 0u32;
    let mut emissive_max_power = 0.0f32;

    if settings.show_directional {
        for (entity, tf, light) in directional_lights.iter() {
            directional_count += 1;
            let (anchor, scale) = resolve_directional_anchor(tf.translation(), scene_aabb);
            let linear = LinearRgba::from(light.color);
            let rgb = [linear.red, linear.green, linear.blue];
            builder.push_directional_light(DirectionalGizmoDesc {
                anchor,
                dir_to_light: *tf.back(),
                color: rgb,
                scale,
                highlighted: false,
            });
            let tint = light_tint_srgb(rgb, [255, 220, 110], 255);
            markers.push(LightGizmoMarker {
                kind: LightGizmoKind::Directional,
                world_pos: anchor,
                color_srgb: [tint[0], tint[1], tint[2]],
                entity: Some(entity),
                light_slot: None,
                importance: 1.0e9,
                range_hint: scale * 8.0,
                highlighted: false,
            });
        }
    }

    if settings.show_point || settings.show_spot {
        for light_slot in clusters.active_light_slots() {
            let Some(record) = clusters.light_record(light_slot) else {
                continue;
            };
            let is_spot = record.light_type() == LIGHT_TYPE_SPOT;
            if is_spot {
                if !settings.show_spot {
                    continue;
                }
                spot_count += 1;
            } else {
                if !settings.show_point {
                    continue;
                }
                point_count += 1;
            }
            builder.push_local_light(&record, settings.show_range, false);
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
                entity: entity_for_light_slot(light_slot),
                light_slot: Some(light_slot),
                importance: record.color_intensity[3].max(1.0) * record.pos_radius[3].max(1.0),
                range_hint: record.pos_radius[3].max(1.0),
                highlighted: false,
            });
        }
    }

    if settings.show_emissive {
        let all_emissive = emissive_cache.get_or_update(
            ledger,
            pool,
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
            builder.push_emissive_area(item.wmin, item.wmax, item.color_linear, false);
            let tint = light_tint_srgb(item.color_linear, [255, 200, 120], 255);
            markers.push(LightGizmoMarker {
                kind: LightGizmoKind::Emissive,
                world_pos: item.center,
                color_srgb: [tint[0], tint[1], tint[2]],
                entity: Some(item.entity),
                light_slot: None,
                importance: item.power,
                range_hint: item.extents.length().max(0.5),
                highlighted: false,
            });
        }
    }

    input.markers.update(markers);

    let line_segments = builder.segment_count();
    let line_vertices = builder.vertex_count();
    let truncated = builder.truncated();

    let draw = input
        .gpu
        .prepare_lines(ctx, slot, extent, settings.occluded_alpha, scratch)
        .or_fatal("3D 调试线框动态顶点环分配或写入失败，渲染链无法继续")?;

    let stats = LightGizmoStats {
        directional_count,
        point_count,
        spot_count,
        emissive_total,
        emissive_shown,
        emissive_max_power,
        line_segments,
        line_vertices,
        truncated,
        gpu_buffer_bytes: input.gpu.gpu_buffer_bytes(),
    };
    if *input.stats != stats {
        *input.stats = stats;
    }
    Ok(draw)
}
