//! 3D 调试线框、光源 Gizmo 与选中物体描边帧侧备料总入口：
//! - 本文件负责选中实体/子树外轮廓收集与总协调；
//! - 光源 Gizmo 与自发光面光源收集与静态缓存独立在 [`light_gizmos`]。

mod light_gizmos;

pub(in crate::driver) use self::light_gizmos::EmissiveGizmoCache;

use std::collections::HashSet;

use ash::vk;
use bevy::{ecs::system::SystemParam, prelude::*};

use self::light_gizmos::{collect_light_gizmos, LightGizmoCollectArgs};
use crate::{
    common::{error_syntax::ResultTierExt, material::AshMaterial},
    driver::{drawlist::resident_mesh_slot, view::LightQuery},
    render::{
        debug_draw_prep::{
            compute_outline_scissor, DebugLineDraw, DebugLineVertex, OutlineFrameDraw,
            OutlinePrimitiveDraw,
        },
        instance_abi::conservative_world_aabb,
        Context, DebugDrawGpu, LightClusterTable, LightGizmoMarkerList, LightGizmoSettings,
        LightGizmoStats, MeshPool, OutlineSettings, OutlineStats,
    },
    scene::{InstanceLedger, LodGroups, SelectedEntity},
};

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
    pub(in crate::driver) lod_groups: &'a LodGroups,
    pub(in crate::driver) std_materials: &'a Res<'w, Assets<AshMaterial>>,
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
    lod_groups: &LodGroups,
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
            && let Some(mesh_slot) = resident_mesh_slot(pool, lod_groups, row.mesh.id())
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
    let selected_entity = input.selected.entity();
    let selected_light_slot = input.selected.light_slot();

    // 1. 选中物体外轮廓（按需单通道剪影掩码，未选中时零绘制、零懒分配）
    let mut outline_settings = *input.outline_settings;
    outline_settings.clamp_all();
    let (outline_primitives, outline_aabbs) = if outline_settings.enabled
        && let Some(root) = selected_entity
    {
        collect_selected_subtree_primitives(
            root,
            &input.children,
            args.ledger,
            args.pool,
            args.lod_groups,
        )
    } else {
        (Vec::new(), Vec::new())
    };
    let drawn_primitives = outline_primitives.len() as u32;
    let composite_scissor = compute_outline_scissor(
        &outline_aabbs,
        args.view_proj,
        args.extent,
        outline_settings.width_px,
    );
    let outline = input
        .gpu
        .prepare_outline(
            args.ctx,
            args.slot,
            args.extent,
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

    // 2. 3D 调试线框与光源 Gizmo（支持选中光源强制高亮联动）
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

    let collected = collect_light_gizmos(
        LightGizmoCollectArgs {
            settings,
            gizmo_master,
            selected_entity,
            selected_light_slot,
            scene_aabb: args.scene_aabb,
            scene_clean: args.scene_clean,
            ledger: args.ledger,
            pool: args.pool,
            lod_groups: args.lod_groups,
            std_materials: args.std_materials,
            directional_lights: args.directional_lights,
            clusters: args.clusters,
            entity_for_light_slot: args.entity_for_light_slot,
            emissive_cache: args.emissive_cache,
        },
        scratch,
    );
    input.markers.update(collected.markers);

    let lines = input
        .gpu
        .prepare_lines(args.ctx, args.slot, args.extent, settings.occluded_alpha, scratch)
        .or_fatal("3D 调试线框动态顶点环分配或写入失败，渲染链无法继续")?;

    let stats = LightGizmoStats {
        directional_count: collected.directional_count,
        point_count: collected.point_count,
        spot_count: collected.spot_count,
        emissive_total: collected.emissive_total,
        emissive_shown: collected.emissive_shown,
        emissive_max_power: collected.emissive_max_power,
        line_segments: collected.line_segments,
        line_vertices: collected.line_vertices,
        truncated: collected.truncated,
        gpu_buffer_bytes: input.gpu.gpu_buffer_bytes(),
    };
    if *input.stats != stats {
        *input.stats = stats;
    }
    Ok(DebugDrawPrepared { lines, outline })
}
