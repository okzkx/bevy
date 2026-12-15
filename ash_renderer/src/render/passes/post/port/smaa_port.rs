//! SMAA 强类型控制面：`apply_smaa_settings`。

use bevy::prelude::World;

use crate::render::core::port_error::{port_res_mut, PortError};

use super::super::config::SmaaSettings;

/// `smaa_set` 返回的新状态与前值。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmaaSetResult {
    pub enabled: bool,
    pub previous: bool,
}

/// 切换 SMAA 开关并返回前值。
///
/// # Errors
/// `SmaaSettings` 资源缺席。
pub fn apply_smaa_settings(enabled: bool, world: &mut World) -> Result<SmaaSetResult, PortError> {
    let mut settings = port_res_mut::<SmaaSettings>(world)?;
    let previous = std::mem::replace(&mut settings.enabled, enabled);
    Ok(SmaaSetResult { enabled, previous })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smaa_port_returns_previous_state() {
        let mut world = World::new();
        world.insert_resource(SmaaSettings { enabled: true });
        let r = apply_smaa_settings(false, &mut world).unwrap();
        assert_eq!(
            r,
            SmaaSetResult {
                enabled: false,
                previous: true
            }
        );
        assert!(!world.resource::<SmaaSettings>().enabled);
    }
}
