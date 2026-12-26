//! 环境光照设置端口：`apply_ibl_settings`（先全量校验、后原子提交）。

use bevy::prelude::*;
use serde::Deserialize;

use ash_render_core::core::port_error::{port_res_mut as res_mut, PortError};
use crate::ibl::config::{IblSettings, IBL_MODE_PROBE16, IBL_MODE_SH_L2};

/// `ash_renderer/ibl_set` 的强类型入参（字段全部可省，缺省不动）。
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct IblSetParams {
    pub enabled: Option<bool>,
    pub intensity: Option<f32>,
    pub diffuse_mode: Option<String>,
}

/// 环境光照设置现值快照（`ibl_set` 回显与 `ibl_stats` 共用）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IblSettingsSnapshot {
    pub enabled: bool,
    pub intensity: f32,
    pub mode: u32,
    pub diffuse_mode: &'static str,
}

impl IblSettingsSnapshot {
    #[must_use]
    pub fn from_settings(ibl: &IblSettings) -> Self {
        Self {
            enabled: ibl.enabled,
            intensity: ibl.intensity,
            mode: ibl.mode,
            diffuse_mode: IblSettings::mode_name(ibl.mode),
        }
    }
}

/// `apply_ibl_settings` 的强类型回显：记录本批实际应用的字段及最新完整设置。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IblSetResult {
    pub applied_enabled: Option<bool>,
    pub applied_intensity: Option<f32>,
    pub applied_diffuse_mode: Option<&'static str>,
    pub current: IblSettingsSnapshot,
}

/// `ash_renderer/ibl_set`：原子校验并更新开关、强度与漫反射编码。
///
/// 校验任一字段失败立即返回错误且**绝不产生部分写入**。
///
/// # Errors
/// 字段全空、强度非有限或为负、`diffuse_mode` 非 `sh_l2`/`probe16` 或资源缺席。
pub fn apply_ibl_settings(
    params: IblSetParams,
    world: &mut World,
) -> Result<IblSetResult, PortError> {
    if params.enabled.is_none() && params.intensity.is_none() && params.diffuse_mode.is_none() {
        return Err(PortError::invalid_params(
            "无有效字段（enabled/intensity/diffuse_mode 任一）",
        ));
    }

    // ---- 阶段 1：全量校验（只读入参，不碰 World）----
    if let Some(intensity) = params.intensity
        && (!intensity.is_finite() || intensity < 0.0)
    {
        return Err(PortError::invalid_params("intensity 须为非负有限值"));
    }
    let parsed_mode = match params.diffuse_mode.as_deref() {
        Some("sh_l2") => Some((IBL_MODE_SH_L2, "sh_l2")),
        Some("probe16") => Some((IBL_MODE_PROBE16, "probe16")),
        Some(other) => {
            return Err(PortError::invalid_params(format!(
                "diffuse_mode 只收 sh_l2/probe16，收到 {other:?}"
            )))
        }
        None => None,
    };

    // ---- 阶段 2：原子提交 ----
    let mut ibl = res_mut::<IblSettings>(world)?;
    if let Some(enabled) = params.enabled {
        ibl.enabled = enabled;
    }
    if let Some(intensity) = params.intensity {
        ibl.intensity = intensity;
    }
    if let Some((mode, _)) = parsed_mode {
        ibl.mode = mode;
    }

    Ok(IblSetResult {
        applied_enabled: params.enabled,
        applied_intensity: params.intensity,
        applied_diffuse_mode: parsed_mode.map(|(_, name)| name),
        current: IblSettingsSnapshot::from_settings(&ibl),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_ibl_settings_is_atomic_on_invalid_field() {
        let mut world = World::new();
        world.insert_resource(IblSettings::default());

        // enabled 合法但 intensity 非法：enabled 也不得被修改
        let err = apply_ibl_settings(
            IblSetParams {
                enabled: Some(false),
                intensity: Some(-1.0),
                diffuse_mode: Some("probe16".to_owned()),
            },
            &mut world,
        )
        .unwrap_err();
        assert!(matches!(err, PortError::InvalidParams(_)));
        let after = world.resource::<IblSettings>();
        assert!(after.enabled);
        assert_eq!(after.intensity, 1.0);
        assert_eq!(after.mode, IBL_MODE_SH_L2);

        // enabled/intensity 合法但 diffuse_mode 非法：全量回滚
        let err = apply_ibl_settings(
            IblSetParams {
                enabled: Some(false),
                intensity: Some(2.5),
                diffuse_mode: Some("invalid".to_owned()),
            },
            &mut world,
        )
        .unwrap_err();
        assert!(matches!(err, PortError::InvalidParams(_)));
        let after = world.resource::<IblSettings>();
        assert!(after.enabled);
        assert_eq!(after.intensity, 1.0);
        assert_eq!(after.mode, IBL_MODE_SH_L2);

        // 全合法时原子生效
        let res = apply_ibl_settings(
            IblSetParams {
                enabled: Some(false),
                intensity: Some(2.5),
                diffuse_mode: Some("probe16".to_owned()),
            },
            &mut world,
        )
        .unwrap();
        assert_eq!(res.applied_enabled, Some(false));
        assert_eq!(res.applied_intensity, Some(2.5));
        assert_eq!(res.applied_diffuse_mode, Some("probe16"));
        assert!(!res.current.enabled);
        assert_eq!(res.current.intensity, 2.5);
        assert_eq!(res.current.mode, IBL_MODE_PROBE16);
    }

    #[test]
    fn apply_ibl_settings_rejects_empty_params() {
        let mut world = World::new();
        world.insert_resource(IblSettings::default());
        assert!(apply_ibl_settings(IblSetParams::default(), &mut world).is_err());
    }
}
