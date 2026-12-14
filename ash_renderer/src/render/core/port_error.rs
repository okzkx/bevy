//! 功能控制面（`*_port`）统一错误与 World 取资源助手。
//!
//! 控制面只暴露领域级错误，不依赖 `bevy::remote`；协议层用一行转换把本类型
//! 映射到 `BrpError`（`InvalidParams` → -32602，`Internal` → INTERNAL_ERROR）。

use std::fmt::{self, Display};

use bevy::ecs::component::Mutable;
use bevy::prelude::*;

use crate::render::core::device::buffer::HostRead;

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

/// 从偏移 0 读回 `len` 字节（各 feature 控制面共用）。
pub(crate) fn port_read_buffer(
    buffer: &mut impl HostRead,
    len: usize,
    what: &str,
) -> Result<Vec<u8>, PortError> {
    let mut bytes = vec![0u8; len];
    buffer
        .host_read(0, &mut bytes)
        .map_err(port_internal(what))?;
    Ok(bytes)
}

/// 整段按 4 字节小端字解析。
pub(crate) fn port_words(bytes: &[u8]) -> Vec<u32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect()
}

/// `offset` 起 `len` 字节子段；越界报 `PortError::Internal`。
pub(crate) fn port_bytes_at(bytes: &[u8], offset: usize, len: usize) -> Result<&[u8], PortError> {
    offset
        .checked_add(len)
        .and_then(|end| bytes.get(offset..end))
        .ok_or_else(|| out_of_range(bytes, offset, len))
}

/// `offset` 处小端 `u32`；越界报 `PortError::Internal`。
pub(crate) fn port_u32_at(bytes: &[u8], offset: usize) -> Result<u32, PortError> {
    bytes
        .get(offset..)
        .and_then(<[u8]>::first_chunk::<4>)
        .map(|c| u32::from_le_bytes(*c))
        .ok_or_else(|| out_of_range(bytes, offset, 4))
}

/// `offset` 处小端 `f32`；越界报 `PortError::Internal`。
pub(crate) fn port_f32_at(bytes: &[u8], offset: usize) -> Result<f32, PortError> {
    port_u32_at(bytes, offset).map(f32::from_bits)
}

/// `offset` 处小端 IEEE half；越界报 `PortError::Internal`。
pub(crate) fn port_f16_at(bytes: &[u8], offset: usize) -> Result<f32, PortError> {
    let raw = port_bytes_at(bytes, offset, 2)?;
    Ok(crate::render::passes::ibl::half_to_f32(u16::from_le_bytes(
        [raw[0], raw[1]],
    )))
}

fn out_of_range(bytes: &[u8], offset: usize, len: usize) -> PortError {
    PortError::Internal(format!(
        "读回越界：偏移 {offset} 取 {len} 字节，读回段仅 {} 字节",
        bytes.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_readback_is_little_endian_and_bounds_checked() {
        assert_eq!(port_f16_at(&[0x00, 0x3c], 0).unwrap(), 1.0);
        assert_eq!(port_f16_at(&[0x00, 0x00], 0).unwrap(), 0.0);
        assert!(port_f16_at(&[0x00], 0).is_err());
        assert!(port_f16_at(&[0x00, 0x3c], usize::MAX).is_err());
    }
}
