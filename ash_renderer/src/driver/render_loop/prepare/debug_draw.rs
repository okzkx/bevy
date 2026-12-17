//! 3D 调试线框与光源 Gizmo 帧侧备料：收集方向光实体与常驻局部灯表（兼容 ECS 实体灯
//! 与 BRP `light_spawn` 注入灯），写入 [`DebugDrawGpu`] 动态顶点环并更新 [`LightGizmoStats`]。
//! 总开关关闭时立即返回 `None`，不触发懒分配、不产生任何 GPU 绘制命令。

use ash::vk;
use bevy::{ecs::system::SystemParam, prelude::*};

use crate::{
    common::error_syntax::ResultTierExt,
    driver::view::LightQuery,
    render::{
        resolve_directional_anchor, Context, DebugDrawGpu, DebugLineBuilder, DebugLineDraw,
        DebugLineVertex, DirectionalGizmoDesc, LightClusterTable, LightGizmoSettings,
        LightGizmoStats,
    },
};

const LIGHT_TYPE_SPOT: u32 = 1;

/// 3D 调试线框备料取用束。
#[derive(SystemParam)]
pub(in crate::driver) struct DebugDrawInput<'w> {
    pub(in crate::driver) gpu: ResMut<'w, DebugDrawGpu>,
    pub(in crate::driver) settings: Res<'w, LightGizmoSettings>,
    pub(in crate::driver) stats: ResMut<'w, LightGizmoStats>,
}

/// `prepare_debug_draw` 的输入上下文束。
pub(in crate::driver) struct DebugDrawFrameArgs<'a, 'w, 's> {
    pub(in crate::driver) ctx: &'a Context,
    pub(in crate::driver) slot: usize,
    pub(in crate::driver) extent: vk::Extent2D,
    pub(in crate::driver) scene_aabb: Option<(Vec3, Vec3)>,
    pub(in crate::driver) directional_lights: &'a LightQuery<'w, 's>,
    pub(in crate::driver) clusters: &'a LightClusterTable,
}

/// 准备本帧 3D 调试线框绘制束（解析光源：方向光 / 点光源 / 聚光灯）。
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
        directional_lights,
        clusters,
    } = args;
    let mut settings = *input.settings;
    settings.clamp_all();

    if !settings.any_category_enabled() {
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
    let mut directional_count = 0u32;
    let mut point_count = 0u32;
    let mut spot_count = 0u32;

    if settings.show_directional {
        for (tf, light) in directional_lights.iter() {
            directional_count += 1;
            let (anchor, scale) = resolve_directional_anchor(tf.translation(), scene_aabb);
            let linear = LinearRgba::from(light.color);
            builder.push_directional_light(DirectionalGizmoDesc {
                anchor,
                dir_to_light: *tf.back(),
                color: [linear.red, linear.green, linear.blue],
                scale,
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
        }
    }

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
        emissive_total: 0,
        emissive_shown: 0,
        emissive_max_power: 0.0,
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
