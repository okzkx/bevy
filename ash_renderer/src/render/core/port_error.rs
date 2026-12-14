//! 功能控制面（`*_port`）统一错误与 World 取资源助手。
//!
//! 控制面只暴露领域级错误，不依赖 `bevy::remote`；协议层用一行转换把本类型
//! 映射到 `BrpError`（`InvalidParams` → -32602，`Internal` → INTERNAL_ERROR）。

use std::fmt::{self, Display};

use bevy::ecs::component::Mutable;
use bevy::prelude::*;

/// 功能控制面错误：区分调用方参数非法与内部/资源状态失败。
#[derive(Debug)]
pub enum PortError {
    /// 参数缺失、未知键或越界。
    InvalidParams(String),
    /// 资源缺席、GPU 回读或内部状态失败。
    Internal(String),
}

impl PortError {
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::InvalidParams(message.into())
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }
}

impl Display for PortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidParams(msg) | Self::Internal(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for PortError {}

/// 内部错误包装，消息格式与协议层既有口径一致：`"{what}: {err}"`。
pub(crate) fn port_internal<E: Display>(what: &str) -> impl FnOnce(E) -> PortError + '_ {
    move |e| PortError::Internal(format!("{what}: {e}"))
}

/// 从 World 取只读资源；缺席回 `PortError::Internal`（消息与 `params::res` 一致）。
pub(crate) fn port_res<T: Resource>(world: &World) -> Result<&T, PortError> {
    world
        .get_resource::<T>()
        .ok_or_else(|| PortError::Internal(format!("资源缺席：{}", std::any::type_name::<T>())))
}

/// 从 World 取可变资源；缺席回 `PortError::Internal`（消息与 `params::res_mut` 一致）。
pub(crate) fn port_res_mut<T: Resource<Mutability = Mutable>>(
    world: &mut World,
) -> Result<Mut<'_, T>, PortError> {
    world
        .get_resource_mut::<T>()
        .ok_or_else(|| PortError::Internal(format!("资源缺席：{}", std::any::type_name::<T>())))
}
