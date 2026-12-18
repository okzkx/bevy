//! 光线求交开关与调试视图设置真源（BRP `ray_tracing_set` 与 overlay 面板共用）。

use ash_render_core::core::port_error::PortError;

/// 调试图子视图合法上界（0 = 命中距离 t，1 = 世界法线，2 = 实例槽 hash）。
pub const RAY_DEBUG_VIEW_MAX: u32 = 2;

/// 光线求交总开关（BRP `ray_tracing_set`）：硬件能力门之上再一层，供 A/B 与降级验证。
/// `enabled == false` 时一切光线求交命令不录、调试图资源释放——画面与无光线求交基线逐位一致。
#[derive(bevy::prelude::Resource, Clone, Copy, Debug, Default)]
pub struct RayTracingSettings {
    /// 总开关（init 按能力门给初值；BRP `ray_tracing_set` 覆写）。
    pub enabled: bool,
    /// 调试图子视图：0 = 命中距离 t，1 = 世界法线，2 = 实例槽 hash（`ray_tracing_dump` 按它解码）。
    pub view: u32,
    /// 调试图开关（默认 false）：只有为 true 时才懒分配调试图并录全屏主射线；关闭时释放显存。
    /// TLAS 仍随 `enabled` 运行，`debug` 只门控调试图分配与 dispatch。
    pub debug: bool,
}

/// 校验调试子视图编号是否在合法范围内（`0..=RAY_DEBUG_VIEW_MAX`）。
///
/// # Errors
/// 编号越界时返回 [`PortError::invalid_params`]。
pub fn validate_ray_debug_view(view: u32) -> Result<u32, PortError> {
    if view > RAY_DEBUG_VIEW_MAX {
        return Err(PortError::invalid_params(format!(
            "view {view} 越界（0 = 命中距离 / 1 = 世界法线 / 2 = 实例槽 hash）"
        )));
    }
    Ok(view)
}
