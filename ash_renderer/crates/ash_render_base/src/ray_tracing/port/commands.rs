//! `ray_tracing_set` 控制面：开关与调试子视图校验落库。

use bevy::prelude::World;

use ash_render_core::core::device::context::Context;
use ash_render_core::core::port_error::{port_res as res, port_res_mut as res_mut, PortError};

use super::super::config::{validate_ray_debug_view, RayTracingSettings};

/// `ash_renderer/ray_tracing_set` 请求参数。
#[derive(serde::Deserialize)]
pub struct RayTracingSetParams {
    pub enabled: bool,
    #[serde(default)]
    pub view: Option<u32>,
    #[serde(default)]
    pub debug: Option<bool>,
}

/// `ash_renderer/ray_tracing_set` 控制面返回的结构化结果。
#[derive(Clone, Copy, Debug)]
pub struct RayTracingSetResult {
    pub enabled: bool,
    pub previous: bool,
    pub view: u32,
    pub debug: bool,
    pub previous_debug: bool,
    pub supported: bool,
}

/// 应用光线求交设置（总开关 + 调试视图开关 + 子视图号）并返回生效值。
///
/// # Errors
/// 视图号越界或 `Context`/`RayTracingSettings` 资源缺席。
pub fn apply_ray_tracing_settings(
    p: RayTracingSetParams,
    world: &mut World,
) -> Result<RayTracingSetResult, PortError> {
    if let Some(view) = p.view {
        validate_ray_debug_view(view)?;
    }
    let supported = res::<Context>(world)?.ray_tracing_support().enabled();
    let mut settings = res_mut::<RayTracingSettings>(world)?;
    let previous = settings.enabled;
    let previous_debug = settings.debug;
    settings.enabled = p.enabled;
    if let Some(view) = p.view {
        settings.view = view;
    }
    if let Some(debug) = p.debug {
        settings.debug = debug;
    }
    Ok(RayTracingSetResult {
        enabled: settings.enabled,
        previous,
        view: settings.view,
        debug: settings.debug,
        previous_debug,
        supported,
    })
}
