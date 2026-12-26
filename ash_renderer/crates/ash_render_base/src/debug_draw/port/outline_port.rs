//! 选中描边控制面：供 BRP `outline_get` / `outline_set` 读写配置与统计。

use bevy::prelude::World;

use ash_render_core::core::port_error::{port_res, port_res_mut, PortError};

use super::super::config::{OutlineSettings, OutlineStats};

/// BRP `outline_set` 的部分更新载荷（全缺省时拒绝写入）。
#[derive(Clone, Copy, Debug, Default, serde::Deserialize)]
pub struct OutlinePatch {
    pub enabled: Option<bool>,
    pub width_px: Option<f32>,
    pub color_srgb: Option<[f32; 3]>,
    pub occluded_alpha: Option<f32>,
    pub reset: Option<bool>,
}

impl OutlinePatch {
    fn is_empty(&self) -> bool {
        self.enabled.is_none()
            && self.width_px.is_none()
            && self.color_srgb.is_none()
            && self.occluded_alpha.is_none()
            && self.reset.is_none()
    }
}

/// BRP 选中描边读回快照：配置 + 每帧只读统计。
#[derive(Clone, Copy, Debug)]
pub struct OutlineSnapshot {
    pub settings: OutlineSettings,
    pub stats: OutlineStats,
}

/// 读取当前选中描边配置与每帧统计。
pub fn read_outline_snapshot(world: &World) -> Result<OutlineSnapshot, PortError> {
    let settings = *port_res::<OutlineSettings>(world)?;
    let stats = world
        .get_resource::<OutlineStats>()
        .copied()
        .unwrap_or_default();
    Ok(OutlineSnapshot { settings, stats })
}

/// 原子校验并应用选中描边配置补丁，返回更新后的快照。
///
/// # Errors
/// 补丁全空、存在非有限浮点字段或配置资源缺失。
pub fn apply_outline_patch(
    patch: OutlinePatch,
    world: &mut World,
) -> Result<OutlineSnapshot, PortError> {
    if patch.is_empty() {
        return Err(PortError::invalid_params(
            "params 缺失：请至少提供一个可更新字段或 reset",
        ));
    }
    if let Some(v) = patch.width_px
        && !v.is_finite()
    {
        return Err(PortError::invalid_params("width_px 须为有限数值"));
    }
    if let Some(v) = patch.occluded_alpha
        && !v.is_finite()
    {
        return Err(PortError::invalid_params("occluded_alpha 须为有限数值"));
    }
    if let Some(c) = patch.color_srgb
        && !c.iter().all(|v| v.is_finite())
    {
        return Err(PortError::invalid_params("color_srgb 分量须为有限数值"));
    }

    let settings = {
        let mut s = port_res_mut::<OutlineSettings>(world)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outline_port_rejects_empty_and_non_finite_patch() {
        let mut world = World::new();
        let initial = OutlineSettings::default();
        world.insert_resource(initial);

        assert!(matches!(
            apply_outline_patch(OutlinePatch::default(), &mut world),
            Err(PortError::InvalidParams(_))
        ));
        assert!(matches!(
            apply_outline_patch(
                OutlinePatch {
                    enabled: Some(false),
                    color_srgb: Some([1.0, f32::INFINITY, 0.0]),
                    ..Default::default()
                },
                &mut world,
            ),
            Err(PortError::InvalidParams(_))
        ));
        assert_eq!(*world.resource::<OutlineSettings>(), initial);
    }
}
