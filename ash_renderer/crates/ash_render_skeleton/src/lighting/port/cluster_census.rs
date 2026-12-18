//! 分簇计数对照控制面：`read_cluster_census` 从最近一次已提交成功且执行过 `cluster_build`
//! 的帧槽经 `one_shot_readback` 同步安全回读 `DeviceStorage` 计数，与 CPU 参照逐格核对。

use bevy::math::Mat4;
use bevy::prelude::World;

use ash_render_core::core::device::context::Context;
use ash_render_core::core::port_error::{port_internal as internal_err, port_res as res, PortError};
use ash_render_core::resident::tables::light_record::LightRecord;

use super::super::config::{cluster_reference, ClusterGrid};
use super::super::lighting_gpu::LightingGpu;

/// 单个分簇格 GPU/CPU 光源计数不一致样本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterMismatch {
    pub cluster: usize,
    pub gpu: u32,
    pub cpu: usize,
}

/// `cluster_census` 强类型对照结果（纯 Rust 数据，零 `serde_json`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterCensusSnapshot {
    pub grid: [u32; 3],
    pub light_count: u32,
    pub transparent_rows_gpu: u32,
    pub total_assignments_gpu: u64,
    pub total_assignments_cpu: u64,
    pub mismatch_clusters: usize,
    pub mismatch_sample: Vec<ClusterMismatch>,
    pub matched: bool,
}

/// 逐格核对 GPU `cluster_counts`（最近已提交槽）与 CPU [`cluster_reference`]。
///
/// # Errors
/// 尚无已提交的 `cluster_build` 帧槽、资源缺席或显存回读失败。
pub fn read_cluster_census(
    view_proj: Mat4,
    transparent_rows: u32,
    world: &mut World,
) -> Result<ClusterCensusSnapshot, PortError> {
    let (extent, light_count, lights, grid, gpu_counts): (
        ash::vk::Extent2D,
        u32,
        Vec<LightRecord>,
        ClusterGrid,
        Vec<u32>,
    ) = {
        let ctx = res::<Context>(world)?;
        let lighting = res::<LightingGpu>(world)?;
        let slot = lighting.last_submitted_slot().ok_or_else(|| {
            PortError::Internal("尚未完成任一帧 cluster_build 提交，无法回读分簇计数".into())
        })?;
        let table = lighting.clusters();
        let light_count = table.light_count();
        let lights = (0..light_count)
            .map(|s| table.light_record(s).unwrap_or(LightRecord::DEAD))
            .collect();
        let counts = table
            .readback_counts(ctx, slot)
            .map_err(internal_err("cluster 计数读失败"))?;
        (table.extent(), light_count, lights, table.grid(), counts)
    };

    let inv_view_proj = view_proj.inverse();
    let ref_lists = cluster_reference(view_proj, inv_view_proj, extent, grid, &lights);
    let mut mismatch_sample = Vec::new();
    let mut mismatch_clusters = 0usize;
    let mut total_assignments_gpu = 0u64;
    let mut total_assignments_cpu = 0u64;

    for (ci, (gpu, cpu)) in gpu_counts.iter().zip(&ref_lists).enumerate() {
        total_assignments_gpu += u64::from(*gpu);
        total_assignments_cpu += cpu.len() as u64;
        if (*gpu as usize) != cpu.len() {
            mismatch_clusters += 1;
            if mismatch_sample.len() < 16 {
                mismatch_sample.push(ClusterMismatch {
                    cluster: ci,
                    gpu: *gpu,
                    cpu: cpu.len(),
                });
            }
        }
    }

    Ok(ClusterCensusSnapshot {
        grid: [grid.tiles_x, grid.tiles_y, grid.slices],
        light_count,
        transparent_rows_gpu: transparent_rows,
        total_assignments_gpu,
        total_assignments_cpu,
        mismatch_clusters,
        mismatch_sample,
        matched: mismatch_clusters == 0 && total_assignments_gpu == total_assignments_cpu,
    })
}
