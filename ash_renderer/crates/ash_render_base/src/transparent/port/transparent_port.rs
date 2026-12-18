//! 透明层控制面：`read_transparent_row_count` 与 `read_transparent_sort_snapshot`。
//! 均基于 [`TransparentGpu::last_submitted`] 定位最近一次已提交且真正执行过透明段的帧槽，
//! 经 `one_shot_readback` 同步安全回读 `DeviceStorage`，彻底消除硬编码槽 0 无同步竞态；
//! 当上一已提交帧跳过透明段（空场或无透明材质）时直接返回 0 / 空 padding 快照，零 GPU 停顿。

use bevy::prelude::World;

use ash_render_core::core::device::context::Context;
use ash_render_core::core::port_error::{port_internal, port_res, port_words, PortError};

use super::super::config::TRANSPARENT_CAPACITY;
use super::super::transparent_gpu::TransparentGpu;

/// 透明排序回读快照（纯强类型 Rust 数据，供协议层与 `InstanceLedger` 对账）。
pub struct TransparentSortSnapshot {
    pub capacity: usize,
    pub gpu_indices: Vec<u32>,
    pub gpu_keys: Vec<f32>,
}

/// 读取最近已提交帧的透明行计数（供 `cluster_census` 使用）。
///
/// # Errors
/// 资源缺席或显存回读失败。
pub fn read_transparent_row_count(world: &World) -> Result<u32, PortError> {
    let gpu = port_res::<TransparentGpu>(world)?;
    let Some((slot, executed)) = gpu.last_submitted() else {
        return Ok(0);
    };
    if !executed {
        return Ok(0);
    }
    let ctx = port_res::<Context>(world)?;
    gpu.targets()
        .readback_count(ctx, slot)
        .map_err(port_internal("透明行计数回读失败"))
}

/// 回读最近已提交帧 GPU 排序后的透明实例索引与深度键（供 `transparent_sort_check` 使用）。
///
/// # Errors
/// 资源缺席或显存回读失败。
pub fn read_transparent_sort_snapshot(world: &World) -> Result<TransparentSortSnapshot, PortError> {
    let capacity = TRANSPARENT_CAPACITY as usize;
    let gpu = port_res::<TransparentGpu>(world)?;
    let Some((slot, executed)) = gpu.last_submitted() else {
        return Ok(empty_sort_snapshot(capacity));
    };
    if !executed {
        return Ok(empty_sort_snapshot(capacity));
    }
    let ctx = port_res::<Context>(world)?;
    let mut indices_bytes = vec![0u8; capacity * 4];
    let mut keys_bytes = vec![0u8; capacity * 4];
    gpu.targets()
        .readback_sort(ctx, slot, &mut indices_bytes, &mut keys_bytes)
        .map_err(port_internal("透明排序回读失败"))?;
    let gpu_indices = port_words(&indices_bytes);
    let gpu_keys = port_words(&keys_bytes)
        .into_iter()
        .map(f32::from_bits)
        .collect();
    Ok(TransparentSortSnapshot {
        capacity,
        gpu_indices,
        gpu_keys,
    })
}

fn empty_sort_snapshot(capacity: usize) -> TransparentSortSnapshot {
    TransparentSortSnapshot {
        capacity,
        gpu_indices: vec![0; capacity],
        gpu_keys: vec![f32::NEG_INFINITY; capacity],
    }
}
