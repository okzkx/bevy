//! 光源 3D Gizmo 每帧只读统计（供调试面板与 BRP `light_gizmo_get` 展示与对账）。

use bevy::prelude::Resource;

/// 光源 Gizmo 单帧采集与提交统计。
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct LightGizmoStats {
    pub directional_count: u32,
    pub point_count: u32,
    pub spot_count: u32,
    pub emissive_total: u32,
    pub emissive_shown: u32,
    pub emissive_max_power: f32,
    pub line_segments: u32,
    pub line_vertices: u32,
    pub truncated: bool,
    pub gpu_buffer_bytes: u64,
}
