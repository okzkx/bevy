//! 3D 调试线框、光源 Gizmo 与选中物体描边帧侧备料：
//! - 收集方向光实体、常驻局部灯表（兼容 ECS 实体灯与 BRP `light_spawn` 注入灯）与自发光面光源；
//! - 选中光源实体或常驻局部灯槽号时，即使全局光源 Gizmo 关闭也自动联动高亮显示该灯 3D 线框与衰减范围；
//! - 选中带网格实体（或含网格子树的父节点）时，递归收集整棵子树已驻留图元写入单通道剪影掩码，
//!   未选中或描边关闭时整段跳过零耗时、零懒分配。

use std::collections::HashSet;

use ash::vk;
use bevy::{ecs::system::SystemParam, pbr::StandardMaterial, prelude::*};

use crate::{
    common::error_syntax::ResultTierExt,
    driver::view::LightQuery,
    render::{
        debug_draw_prep::{
            compute_outline_scissor, estimate_emissive_power, filter_emissive_by_power,
            light_tint_srgb, resolve_directional_anchor, DebugLineBuilder, DebugLineDraw,
            DebugLineVertex, DirectionalGizmoDesc, EmissiveAreaLight, OutlineFrameDraw,
            OutlinePrimitiveDraw,
        },
        instance_abi::conservative_world_aabb,
        Context, DebugDrawGpu, LightClusterTable, LightGizmoKind, LightGizmoMarker,
        LightGizmoMarkerList, LightGizmoSettings, LightGizmoStats, MeshPool, OutlineSettings,
        OutlineStats,
    },
    scene::{InstanceLedger, SelectedEntity},
};

const LIGHT_TYPE_SPOT: u32 = 1;

/// 3D 调试线框与选中描边备料取用束。
#[derive(SystemParam)]
pub(in crate::driver) struct DebugDrawInput<'w, 's> {
    pub(in crate::driver) gpu: ResMut<'w, DebugDrawGpu>,
    pub(in crate::driver) settings: Res<'w, LightGizmoSettings>,
    pub(in crate::driver) stats: ResMut<'w, LightGizmoStats>,
    pub(in crate::driver) markers: ResMut<'w, LightGizmoMarkerList>,
    pub(in crate::driver) outline_settings: Res<'w, OutlineSettings>,
    pub(in crate::driver) outline_stats: ResMut<'w, OutlineStats>,
    pub(in crate::driver) selected: Res<'w, SelectedEntity>,
    pub(in crate::driver) children: Query<'w, 's, Option<&'static Children>>,
}

/// 调试绘制与选中描边单帧备料产出。
pub(in crate::driver) struct DebugDrawPrepared {
    pub(in crate::driver) lines: Option<DebugLineDraw>,
    pub(in crate::driver) outline: Option<OutlineFrameDraw>,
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

/// `prepare_debug_draw` 的输入上下文束。
pub(in crate::driver) struct DebugDrawFrameArgs<'a, 'w, 's> {
    pub(in crate::driver) ctx: &'a Context,
    pub(in crate::driver) slot: usize,
    pub(in crate::driver) extent: vk::Extent2D,
    pub(in crate::driver) view_proj: Mat4,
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

type WorldAabb = ([f32; 3], [f32; 3]);

/// 收集选中实体（含其父节点子树）全部已驻留的可渲染图元及其世界 AABB，用于合画统一外轮廓与硬件 Scissor 裁剪。
pub(crate) fn collect_selected_subtree_primitives(
    root: Entity,
    children: &Query<Option<&Children>>,
    ledger: &InstanceLedger,
    pool: &MeshPool,
) -> (Vec<OutlinePrimitiveDraw>, Vec<WorldAabb>) {
    let mut stack = vec![root];
    let mut visited = HashSet::new();
    let mut out = Vec::new();
    let mut aabbs = Vec::new();
    while let Some(entity) = stack.pop() {
        if !visited.insert(entity) {
            continue;
        }
        if let Some(row) = ledger.row(entity)
            && let Some(instance_slot) = row.instance_slot
            && let Some(mesh_slot) = pool.resident(row.mesh.id())
            && mesh_slot.index_count > 0
        {
            out.push(OutlinePrimitiveDraw {
                first_index: mesh_slot.first_index(),
                index_count: mesh_slot.index_count,
                vertex_base: mesh_slot.vertex_base(),
                instance_slot,
            });
            aabbs.push(conservative_world_aabb(
                &row.model,
                mesh_slot.local_aabb.0,
                mesh_slot.local_aabb.1,
            ));
        }
        if let Ok(Some(kids)) = children.get(entity) {
            for child in kids.iter().rev() {
                stack.push(child);
            }
        }
    }
    (out, aabbs)
}

/// 准备本帧 3D 调试线框与选中物体外轮廓录制束，并同步发布世界光源标记清单。
pub(in crate::driver) fn prepare_debug_draw(
    input: &mut DebugDrawInput<'_, '_>,
    args: DebugDrawFrameArgs<'_, '_, '_>,
    scratch: &mut Vec<DebugLineVertex>,
) -> Result<DebugDrawPrepared, BevyError> {
    let DebugDrawFrameArgs {
        ctx,
        slot,
        extent,
        view_proj,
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

    let selected_entity = input.selected.entity();
    let selected_light_slot = input.selected.light_slot();

    // ---- 1. 选中物体外轮廓（按需单通道剪影掩码，未选中时零绘制、零懒分配） ----
    let mut outline_settings = *input.outline_settings;
    outline_settings.clamp_all();
    let (outline_primitives, outline_aabbs) = if outline_settings.enabled
        && let Some(root) = selected_entity
    {
        collect_selected_subtree_primitives(root, &input.children, ledger, pool)
    } else {
        (Vec::new(), Vec::new())
    };
    let drawn_primitives = outline_primitives.len() as u32;
    let composite_scissor =
        compute_outline_scissor(&outline_aabbs, view_proj, extent, outline_settings.width_px);
    let outline = input
        .gpu
        .prepare_outline(
            ctx,
            slot,
            extent,
            outline_settings,
            outline_primitives,
            composite_scissor,
        )
        .or_fatal("选中描边剪影掩码分配失败，渲染链无法继续")?;
    let next_outline_stats = OutlineStats {
        active: outline.is_some(),
        drawn_primitives,
        mask_gpu_bytes: input.gpu.outline_mask_gpu_bytes(),
    };
    if *input.outline_stats != next_outline_stats {
        *input.outline_stats = next_outline_stats;
    }

    // ---- 2. 3D 调试线框与光源 Gizmo（支持选中光源强制高亮联动） ----
    let mut settings = *input.settings;
    settings.clamp_all();
    let gizmo_master = settings.any_category_enabled();
    let has_selection = selected_entity.is_some() || selected_light_slot.is_some();

    if !gizmo_master && !has_selection {
        input.markers.clear();
        let idle = LightGizmoStats {
            gpu_buffer_bytes: input.gpu.gpu_buffer_bytes(),
            ..LightGizmoStats::default()
        };
        if *input.stats != idle {
            *input.stats = idle;
        }
        return Ok(DebugDrawPrepared {
            lines: None,
            outline,
        });
    }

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
        let draw_this = (gizmo_master && settings.show_directional) || is_selected;
        if !draw_this {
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
        if gizmo_master && settings.show_badges || is_selected {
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

    input.markers.update(markers);

    let line_segments = builder.segment_count();
    let line_vertices = builder.vertex_count();
    let truncated = builder.truncated();

    let lines = input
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
    Ok(DebugDrawPrepared { lines, outline })
}
