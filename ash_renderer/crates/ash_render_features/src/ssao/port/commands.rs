//! SSAO 设置控制面：`apply_ssao_settings`。

use bevy::prelude::World;

use ash_render_core::core::port_error::{port_res_mut, PortError};
use crate::ssao::config::{SsaoSettings, SsaoSettingsPatch};

/// 应用 SSAO 参数补丁并返回生效后的完整设置。
///
/// # Errors
/// 补丁全空、字段越界或 `SsaoSettings` 资源缺席。
pub fn apply_ssao_settings(
    world: &mut World,
    patch: SsaoSettingsPatch,
) -> Result<SsaoSettings, PortError> {
    if patch.is_empty() {
        return Err(PortError::invalid_params(
            "params 缺失：需要 enabled / radius_m / bias / intensity / steps / full_res / freeze_rotation / direct_ao_strength 之一",
        ));
    }
    let mut settings = port_res_mut::<SsaoSettings>(world)?;
    settings
        .apply_patch(patch)
        .map_err(PortError::invalid_params)?;
    Ok(*settings)
}
