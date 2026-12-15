//! 阴影控制面写口：`shadow_set` 与 `shadow_compact_set` 参数应用与唯一范围校验。

use bevy::prelude::World;

use crate::render::core::port_error::{port_res_mut as res_mut, PortError};

use super::super::config::ShadowSettings;
use super::super::shadow_gpu::ShadowGpu;

/// `shadow_set` 请求参数（增量更新）。
#[derive(Default, Clone, Copy)]
pub struct ShadowSetParams {
    pub enabled: Option<bool>,
    pub force_update: Option<bool>,
}

/// `shadow_set` 写后返回快照。
#[derive(Clone, Copy)]
pub struct ShadowSetResult {
    pub enabled: bool,
    pub previous: bool,
    pub force_update: bool,
    pub previous_force_update: bool,
}

/// 设置阴影总开关，返回修改前的值。
pub fn apply_shadow_enabled(world: &mut World, enabled: bool) -> Result<bool, PortError> {
    let mut settings = res_mut::<ShadowSettings>(world)?;
    Ok(std::mem::replace(&mut settings.enabled, enabled))
}

/// 应用 `shadow_set` 参数，返回修改前后值。
pub fn apply_shadow_settings(
    world: &mut World,
    params: ShadowSetParams,
) -> Result<ShadowSetResult, PortError> {
    let mut settings = res_mut::<ShadowSettings>(world)?;
    let previous = settings.enabled;
    let previous_force_update = settings.force_update;
    if let Some(enabled) = params.enabled {
        settings.enabled = enabled;
    }
    if let Some(force_update) = params.force_update {
        settings.force_update = force_update;
    }
    Ok(ShadowSetResult {
        enabled: settings.enabled,
        previous,
        force_update: settings.force_update,
        previous_force_update,
    })
}

/// 切换阴影命令环压缩路径，返回修改前的值。
pub fn apply_shadow_compact(world: &mut World, enabled: bool) -> Result<bool, PortError> {
    let mut gpu = res_mut::<ShadowGpu>(world)?;
    let previous = gpu.targets().compact();
    gpu.targets_mut().set_compact(enabled);
    gpu.invalidate_cache();
    Ok(previous)
}
