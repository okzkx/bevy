//! 光源 3D Gizmo 控制面：供 BRP `light_gizmo_get` / `light_gizmo_set` 读写配置与统计。

use bevy::prelude::World;

use ash_render_core::core::port_error::{port_res, port_res_mut, PortError};

use super::super::config::{LightGizmoScreenHits, LightGizmoSettings, LightGizmoStats};

/// BRP `light_gizmo_set` 的部分更新载荷（全缺省时拒绝写入）。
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

impl LightGizmoPatch {
    fn is_empty(&self) -> bool {
        self.enabled.is_none()
            && self.show_directional.is_none()
            && self.show_point.is_none()
            && self.show_spot.is_none()
            && self.show_emissive.is_none()
            && self.show_range.is_none()
            && self.show_badges.is_none()
            && self.occluded_alpha.is_none()
            && self.emissive_power_threshold_ratio.is_none()
            && self.emissive_min_power.is_none()
            && self.reset.is_none()
    }
}

/// BRP 读回快照：配置 + 最近帧统计。
#[derive(Clone, Copy, Debug)]
pub struct LightGizmoSnapshot {
    pub settings: LightGizmoSettings,
    pub stats: LightGizmoStats,
    pub badges_drawn: u32,
}

fn check_finite(name: &str, value: Option<f32>) -> Result<(), PortError> {
    if let Some(v) = value
        && !v.is_finite()
    {
        return Err(PortError::invalid_params(format!("{name} 须为有限数值")));
    }
    Ok(())
}

/// 读取当前光源 Gizmo 配置与统计快照。
pub fn read_light_gizmo_snapshot(world: &World) -> Result<LightGizmoSnapshot, PortError> {
    let settings = *port_res::<LightGizmoSettings>(world)?;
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

/// 原子校验并应用光源 Gizmo 部分补丁，返回更新后的配置快照。
///
/// # Errors
/// 补丁全空、存在非有限浮点字段或配置资源缺失。
pub fn apply_light_gizmo_patch(
    patch: LightGizmoPatch,
    world: &mut World,
) -> Result<LightGizmoSnapshot, PortError> {
    if patch.is_empty() {
        return Err(PortError::invalid_params(
            "params 缺失：请至少提供一个可更新字段或 reset",
        ));
    }
    check_finite("occluded_alpha", patch.occluded_alpha)?;
    check_finite(
        "emissive_power_threshold_ratio",
        patch.emissive_power_threshold_ratio,
    )?;
    check_finite("emissive_min_power", patch.emissive_min_power)?;

    let settings = {
        let mut s = port_res_mut::<LightGizmoSettings>(world)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_gizmo_port_rejects_empty_and_non_finite_patch() {
        let mut world = World::new();
        let initial = LightGizmoSettings::default();
        world.insert_resource(initial);

        assert!(matches!(
            apply_light_gizmo_patch(LightGizmoPatch::default(), &mut world),
            Err(PortError::InvalidParams(_))
        ));
        assert!(matches!(
            apply_light_gizmo_patch(
                LightGizmoPatch {
                    enabled: Some(true),
                    occluded_alpha: Some(f32::NAN),
                    ..Default::default()
                },
                &mut world,
            ),
            Err(PortError::InvalidParams(_))
        ));
        // 校验失败时不得半改已有配置。
        assert_eq!(*world.resource::<LightGizmoSettings>(), initial);
    }
}
