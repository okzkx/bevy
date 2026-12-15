//! 光源分簇纯数学：视锥按 32px tile × 32 指数深度片划分的网格计算、CPU 参照求交
//! （供 BRP `cluster_census` 对照）与 160B `ClusterParams` 打包。

use ash::vk;
use bevy::math::{ops, Mat4, Vec3, Vec4};

use crate::common::bytes::{put_f32, put_mat4, put_u32};
use crate::render::resident::tables::light_record::LightRecord;

/// cluster 屏幕 tile 边长（px）。
pub const CLUSTER_TILE_SIZE: u32 = 32;
/// 深度片数。
pub const CLUSTER_SLICES: u32 = 32;
/// 每格最多记几盏灯，超出的丢掉（CPU 参照同样丢）。
pub const MAX_PER_CLUSTER: u32 = 16;
/// 分簇覆盖的视深范围（米）。
pub const CLUSTER_NEAR: f32 = 0.1;
pub const CLUSTER_FAR: f32 = 200.0;

/// cluster 均匀数据大小：两个矩阵 128B + 8 个 4B 标量。
pub const CLUSTER_UNIFORM_SIZE: usize = 160;
/// 每格记录大小：count + `MAX_PER_CLUSTER` 个索引，各 4B。
pub const CLUSTER_RECORD_SIZE: usize = 4 * (1 + MAX_PER_CLUSTER as usize);

/// cluster 网格维度，由渲染尺寸算出。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClusterGrid {
    pub tiles_x: u32,
    pub tiles_y: u32,
    pub slices: u32,
}

impl ClusterGrid {
    /// 格子总数，也是列表与计数表的元素数。
    #[must_use]
    pub fn cluster_count(&self) -> u32 {
        self.tiles_x * self.tiles_y * self.slices
    }
}

/// 屏幕边缘不满一个 tile 的也算一格（与 `cluster_build.wgsl` 一致）。
#[must_use]
pub fn cluster_grid(extent: vk::Extent2D) -> ClusterGrid {
    ClusterGrid {
        tiles_x: extent.width.div_ceil(CLUSTER_TILE_SIZE),
        tiles_y: extent.height.div_ceil(CLUSTER_TILE_SIZE),
        slices: CLUSTER_SLICES,
    }
}

/// 第 `slice` 片的视深区间：`near·(far/near)^(s/S)` 到 `near·(far/near)^((s+1)/S)`，
/// 近处切得密、远处疏。与 `cluster_build.wgsl` 同式。
#[must_use]
fn slice_view_depth(slice: u32, grid: ClusterGrid) -> (f32, f32) {
    let ratio = CLUSTER_FAR / CLUSTER_NEAR;
    let z0 = CLUSTER_NEAR * ops::powf(ratio, slice as f32 / grid.slices as f32);
    let z1 = CLUSTER_NEAR * ops::powf(ratio, (slice as f32 + 1.0) / grid.slices as f32);
    (z0, z1)
}

/// 视深 → NDC z（与 `cluster_build.wgsl` 同式）。透视下 `NDC z = a + b/视深`，
/// 在屏幕中心取两个已知 NDC z 反投影量出视深，解出 a、b。
#[must_use]
fn slice_ndc_z(view_proj: Mat4, inv_view_proj: Mat4, z_view: f32) -> f32 {
    let depth_at = |ndc_z: f32| {
        let p = inv_view_proj * Vec4::new(0.0, 0.0, ndc_z, 1.0);
        (view_proj * (p.truncate() / p.w).extend(1.0)).w
    };
    let (n0, n1) = (0.5, 0.25);
    let (d0, d1) = (depth_at(n0), depth_at(n1));
    let b = (n0 - n1) / (1.0 / d0 - 1.0 / d1);
    let a = n0 - b / d0;
    a + b / z_view
}

/// 像素 → NDC，y 朝上：顶行对应 +1（与 `gbuffer_composite.wgsl` 一致）。
#[must_use]
fn pixel_ndc(px: f32, py: f32, extent: vk::Extent2D) -> (f32, f32) {
    (
        px / extent.width as f32 * 2.0 - 1.0,
        1.0 - 2.0 * py / extent.height as f32,
    )
}

/// CPU 版 `cluster_build`：每格取 8 个角点反投影成世界 AABB，与光源球求交，
/// 返回每格的光源索引列表。
#[must_use]
pub fn cluster_reference(
    view_proj: Mat4,
    inv_view_proj: Mat4,
    extent: vk::Extent2D,
    grid: ClusterGrid,
    lights: &[LightRecord],
) -> Vec<Vec<u32>> {
    let mut out = Vec::with_capacity(grid.cluster_count() as usize);
    for ci in 0..grid.cluster_count() {
        let slice = ci / (grid.tiles_x * grid.tiles_y);
        let tile = ci % (grid.tiles_x * grid.tiles_y);
        let tx = tile % grid.tiles_x;
        let ty = tile / grid.tiles_x;
        let (z0, z1) = slice_view_depth(slice, grid);
        let (cz0, cz1) = (
            slice_ndc_z(view_proj, inv_view_proj, z0),
            slice_ndc_z(view_proj, inv_view_proj, z1),
        );
        let (nx0, ny0) = pixel_ndc(
            (tx * CLUSTER_TILE_SIZE) as f32,
            (ty * CLUSTER_TILE_SIZE) as f32,
            extent,
        );
        let (nx1, ny1) = pixel_ndc(
            ((tx + 1) * CLUSTER_TILE_SIZE) as f32,
            ((ty + 1) * CLUSTER_TILE_SIZE) as f32,
            extent,
        );
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for &(x, y) in &[(nx0, ny0), (nx1, ny0), (nx0, ny1), (nx1, ny1)] {
            for &cz in &[cz0, cz1] {
                let clip = inv_view_proj * Vec4::new(x, y, cz, 1.0);
                let world = clip.truncate() / clip.w;
                min = min.min(world);
                max = max.max(world);
            }
        }
        let mut list = Vec::new();
        for (l, light) in lights.iter().enumerate() {
            let c = Vec3::from_slice(&light.pos_radius[..3]);
            let r = light.pos_radius[3];
            // 已回收的空槽半径为 0，跳过（GPU 同）
            if r <= 0.0 {
                continue;
            }
            let closest = c.clamp(min, max);
            if closest.distance(c) <= r {
                list.push(l as u32);
                if list.len() == MAX_PER_CLUSTER as usize {
                    break;
                }
            }
        }
        out.push(list);
    }
    out
}

/// 打包 cluster 均匀数据。偏移与 WGSL `ClusterParams` 对齐：view_proj @0、
/// inv_view_proj @64、near/far/tiles_x/tiles_y/slices/light_count/extent @128 起。
#[must_use]
pub fn pack_cluster_uniforms(
    view_proj: &Mat4,
    inv_view_proj: &Mat4,
    extent: vk::Extent2D,
    grid: ClusterGrid,
    light_count: u32,
) -> [u8; CLUSTER_UNIFORM_SIZE] {
    let mut out = [0u8; CLUSTER_UNIFORM_SIZE];
    put_mat4(&mut out, 0, view_proj);
    put_mat4(&mut out, 64, inv_view_proj);
    put_f32(&mut out, 128, CLUSTER_NEAR);
    put_f32(&mut out, 132, CLUSTER_FAR);
    put_u32(&mut out, 136, grid.tiles_x);
    put_u32(&mut out, 140, grid.tiles_y);
    put_u32(&mut out, 144, grid.slices);
    put_u32(&mut out, 148, light_count);
    put_f32(&mut out, 152, extent.width as f32);
    put_f32(&mut out, 156, extent.height as f32);
    out
}

#[cfg(test)]
mod tests {
    use super::slice_ndc_z;
    use bevy::math::{Mat4, Vec3};

    /// 相机不在原点时，算出的 NDC z 要等于视深 z 处真实点的 NDC z。
    #[test]
    #[expect(
        deprecated,
        reason = "基准矩阵沿用退役构造器：bevy_math 只重导出 proj 族，view 族的 look_to_mat4 不在出口内，本测试不改写投影语义"
    )]
    fn slice_ndc_z_matches_off_origin_camera() {
        let eye = Vec3::new(5.0, 2.0, 1.0);
        let forward = Vec3::new(-1.0, -0.1, 0.0).normalize();
        let view = Mat4::look_to_rh(eye, forward, Vec3::Y);
        let proj = Mat4::perspective_infinite_reverse_rh(1.0, 16.0 / 9.0, 0.1);
        let view_proj = proj * view;
        let inv_view_proj = view_proj.inverse();
        for z in [0.5_f32, 3.0, 20.0, 150.0] {
            let p = view_proj * (eye + forward * z).extend(1.0);
            let expected = p.z / p.w;
            let got = slice_ndc_z(view_proj, inv_view_proj, z);
            assert!(
                (got - expected).abs() < 1e-5,
                "z={z}: got {got}, expected {expected}"
            );
        }
    }
}
