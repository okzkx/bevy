//! 光源 3D Gizmo 控制面：供 BRP `light_gizmo_get` / `light_gizmo_set` 读写配置与统计。

use bevy::prelude::World;

use ash_render_core::core::port_error::PortError;

use super::super::config::{
    LightGizmoScreenHits, LightGizmoSettings, LightGizmoStats, OutlineSettings, OutlineStats,
};

/// BRP `light_gizmo_set` 的部分更新载荷。
#[derive(Clone, Copy, Debug, Default, serde::Deserialize)]
pub struct LightGizmoPatch {
    pub enabled: Option<bool>,
    pub show_directional: Option<bool>,
    pub show_point: Option<bool>,
    pub show_spot: Option<bool>,
    pub show_emissive: Option<bool>,
    pub show_range: Option<bool>,
    pub show_badges: Option<bool>,
    pub occluded_alpha: Option<f32>,
    pub emissive_power_threshold_ratio: Option<f32>,
    pub emissive_min_power: Option<f32>,
    pub reset: Option<bool>,
}

/// BRP 读回快照：配置 + 最近帧统计。
#[derive(Clone, Copy, Debug)]
pub struct LightGizmoSnapshot {
    pub settings: LightGizmoSettings,
    pub stats: LightGizmoStats,
    pub badges_drawn: u32,
}

/// 读取当前光源 Gizmo 配置与统计快照。
pub fn read_light_gizmo_snapshot(world: &World) -> Result<LightGizmoSnapshot, PortError> {
    let settings = *world
        .get_resource::<LightGizmoSettings>()
        .ok_or_else(|| PortError::internal("LightGizmoSettings 资源缺失"))?;
    let stats = world
        .get_resource::<LightGizmoStats>()
        .copied()
        .unwrap_or_default();
    let badges_drawn = world
        .get_resource::<LightGizmoScreenHits>()
        .map_or(0, |h| h.targets.len() as u32);
    Ok(LightGizmoSnapshot {
        settings,
        stats,
        badges_drawn,
    })
}

/// 应用部分补丁并夹取合法范围，返回更新后的配置快照。
pub fn apply_light_gizmo_patch(
    patch: LightGizmoPatch,
    world: &mut World,
) -> Result<LightGizmoSnapshot, PortError> {
    let settings = {
        let mut s = world
            .get_resource_mut::<LightGizmoSettings>()
            .ok_or_else(|| PortError::internal("LightGizmoSettings 资源缺失"))?;
        if patch.reset == Some(true) {
            *s = LightGizmoSettings::default();
        }
        if let Some(v) = patch.enabled {
            s.enabled = v;
        }
        if let Some(v) = patch.show_directional {
            s.show_directional = v;
        }
        if let Some(v) = patch.show_point {
            s.show_point = v;
        }
        if let Some(v) = patch.show_spot {
            s.show_spot = v;
        }
        if let Some(v) = patch.show_emissive {
            s.show_emissive = v;
        }
        if let Some(v) = patch.show_range {
            s.show_range = v;
        }
        if let Some(v) = patch.show_badges {
            s.show_badges = v;
        }
        if let Some(v) = patch.occluded_alpha {
            s.occluded_alpha = v;
        }
        if let Some(v) = patch.emissive_power_threshold_ratio {
            s.emissive_power_threshold_ratio = v;
        }
        if let Some(v) = patch.emissive_min_power {
            s.emissive_min_power = v;
        }
        s.clamp_all();
        *s
    };
    let stats = world
        .get_resource::<LightGizmoStats>()
        .copied()
        .unwrap_or_default();
    let badges_drawn = world
        .get_resource::<LightGizmoScreenHits>()
        .map_or(0, |h| h.targets.len() as u32);
    Ok(LightGizmoSnapshot {
        settings,
        stats,
        badges_drawn,
    })
}

/// BRP `outline_set` 的部分更新载荷。
#[derive(Clone, Copy, Debug, Default, serde::Deserialize)]
pub struct OutlinePatch {
    pub enabled: Option<bool>,
    pub width_px: Option<f32>,
    pub color_srgb: Option<[f32; 3]>,
    pub occluded_alpha: Option<f32>,
    pub reset: Option<bool>,
}

/// BRP 选中描边读回快照：配置 + 每帧只读统计。
#[derive(Clone, Copy, Debug)]
pub struct OutlineSnapshot {
    pub settings: OutlineSettings,
    pub stats: OutlineStats,
}

/// 读取当前选中描边配置与每帧统计。
pub fn read_outline_snapshot(world: &World) -> Result<OutlineSnapshot, PortError> {
    let settings = *world
        .get_resource::<OutlineSettings>()
        .ok_or_else(|| PortError::internal("OutlineSettings 资源缺失"))?;
    let stats = world
        .get_resource::<OutlineStats>()
        .copied()
        .unwrap_or_default();
    Ok(OutlineSnapshot { settings, stats })
}

/// 应用选中描边配置补丁并夹取合法范围，返回更新后的快照。
pub fn apply_outline_patch(
    patch: OutlinePatch,
    world: &mut World,
) -> Result<OutlineSnapshot, PortError> {
    let settings = {
        let mut s = world
            .get_resource_mut::<OutlineSettings>()
            .ok_or_else(|| PortError::internal("OutlineSettings 资源缺失"))?;
        if patch.reset == Some(true) {
            *s = OutlineSettings::default();
        }
        if let Some(v) = patch.enabled {
            s.enabled = v;
        }
        if let Some(v) = patch.width_px {
            s.width_px = v;
        }
        if let Some(v) = patch.color_srgb {
            s.color_srgb = v;
        }
        if let Some(v) = patch.occluded_alpha {
            s.occluded_alpha = v;
        }
        s.clamp_all();
        *s
    };
    let stats = world
        .get_resource::<OutlineStats>()
        .copied()
        .unwrap_or_default();
    Ok(OutlineSnapshot { settings, stats })
}
