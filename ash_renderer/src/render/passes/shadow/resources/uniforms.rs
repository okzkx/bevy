//! Shadow UBO 布局唯一真源：打包与类型化回读解码同源维护，消除控制面硬编码字节偏移。

use bevy::math::{Mat4, Vec4};

use crate::common::bytes::{put_f32, put_f32s, put_mat4, put_vec4};
use crate::render::core::port_error::{port_f32_at as f32_at, PortError};

use super::super::config::{SHADOW_CASCADES, SHADOW_FAR_MAP_SIZE};

/// `ShadowUniformsLayout` 的 Vulkan uniform buffer 总长（宿主打包与资源 range 共用）。
pub const SHADOW_UBO_SIZE: u32 = 736;

/// shadow UBO 的宿主侧取数产物。
pub struct ShadowUniformsData {
    pub cascade_view_proj: [Mat4; SHADOW_CASCADES],
    /// 4×6 平面（半空间 dot(p,plane)≥0 为内侧）。
    pub planes: [Vec4; SHADOW_CASCADES * 6],
    /// 各 cascade 远端视深（分割带）。
    pub splits: [f32; SHADOW_CASCADES],
    /// 相机 forward（xyz 单位，w=0）。
    pub camera_forward: [f32; 4],
    /// 相机世界位置（xyz，w=0）。
    pub camera_pos: [f32; 4],
    /// shadow map 边长。
    pub map_size: f32,
    /// 开关旗标（0/1）。
    pub enabled: f32,
    /// 逐级联 texel 世界边长（米）。
    pub texel_world: [f32; SHADOW_CASCADES],
    /// 逐级联 1 / 光向盒深（米 → NDC 深度）。
    pub inv_span: [f32; SHADOW_CASCADES],
}

/// 与 `common/shadow_ubo.wgsl` 的 `ShadowUniforms` 逐字节对照。
#[repr(C)]
struct ShadowUniformsLayout {
    cascade_view_proj: [[f32; 4]; 4 * 4],
    planes: [[f32; 4]; 24],
    splits: [f32; 4],
    camera_forward: [f32; 4],
    camera_pos: [f32; 4],
    map_size: f32,
    enabled: f32,
    far_map_size: f32,
    _pad: f32,
    texel_world: [f32; 4],
    inv_span: [f32; 4],
}

const OFF_PLANES: usize = std::mem::offset_of!(ShadowUniformsLayout, planes);
const OFF_SPLITS: usize = std::mem::offset_of!(ShadowUniformsLayout, splits);
const OFF_CAMERA_FORWARD: usize = std::mem::offset_of!(ShadowUniformsLayout, camera_forward);
const OFF_CAMERA_POS: usize = std::mem::offset_of!(ShadowUniformsLayout, camera_pos);
const OFF_MAP_SIZE: usize = std::mem::offset_of!(ShadowUniformsLayout, map_size);
const OFF_ENABLED: usize = std::mem::offset_of!(ShadowUniformsLayout, enabled);
const OFF_FAR_MAP_SIZE: usize = std::mem::offset_of!(ShadowUniformsLayout, far_map_size);
const OFF_TEXEL_WORLD: usize = std::mem::offset_of!(ShadowUniformsLayout, texel_world);
const OFF_INV_SPAN: usize = std::mem::offset_of!(ShadowUniformsLayout, inv_span);

const _: () = {
    assert!(OFF_PLANES == 256);
    assert!(OFF_SPLITS == 640);
    assert!(OFF_CAMERA_FORWARD == 656);
    assert!(OFF_CAMERA_POS == 672);
    assert!(OFF_MAP_SIZE == 688);
    assert!(OFF_ENABLED == 692);
    assert!(OFF_FAR_MAP_SIZE == 696);
    assert!(OFF_TEXEL_WORLD == 704);
    assert!(OFF_INV_SPAN == 720);
    assert!(std::mem::size_of::<ShadowUniformsLayout>() as u32 == SHADOW_UBO_SIZE);
};

/// 按 [`ShadowUniformsLayout`] 偏移排布 UBO 字节。
#[must_use]
pub fn pack_shadow_uniforms(d: &ShadowUniformsData) -> [u8; SHADOW_UBO_SIZE as usize] {
    let mut out = [0u8; SHADOW_UBO_SIZE as usize];
    for (i, m) in d.cascade_view_proj.iter().enumerate() {
        put_mat4(&mut out, i * 64, m);
    }
    for (i, p) in d.planes.iter().enumerate() {
        put_vec4(&mut out, OFF_PLANES + i * 16, &p.to_array());
    }
    put_f32s(&mut out, OFF_SPLITS, &d.splits);
    put_vec4(&mut out, OFF_CAMERA_FORWARD, &d.camera_forward);
    put_vec4(&mut out, OFF_CAMERA_POS, &d.camera_pos);
    put_f32(&mut out, OFF_MAP_SIZE, d.map_size);
    put_f32(&mut out, OFF_ENABLED, d.enabled);
    put_f32(&mut out, OFF_FAR_MAP_SIZE, SHADOW_FAR_MAP_SIZE as f32);
    put_f32s(&mut out, OFF_TEXEL_WORLD, &d.texel_world);
    put_f32s(&mut out, OFF_INV_SPAN, &d.inv_span);
    out
}

/// 控制面回读解码后的类型化 UBO 快照。
pub struct ShadowUboDecoded {
    pub view_proj_rows: [Vec<Vec<f32>>; SHADOW_CASCADES],
    pub planes: [[Vec4; 6]; SHADOW_CASCADES],
    pub splits: [f32; SHADOW_CASCADES],
    pub texel_world: [f32; SHADOW_CASCADES],
    pub inv_span: [f32; SHADOW_CASCADES],
}

/// 从 UBO 原始字节解码全部级联矩阵、视锥平面与标定参数（与 `pack_shadow_uniforms` 同源）。
pub fn decode_shadow_ubo(bytes: &[u8]) -> Result<ShadowUboDecoded, PortError> {
    let mut planes = [[Vec4::ZERO; 6]; SHADOW_CASCADES];
    for (c, cascade) in planes.iter_mut().enumerate() {
        for (p, plane) in cascade.iter_mut().enumerate() {
            let base = OFF_PLANES + (c * 6 + p) * 16;
            *plane = Vec4::new(
                f32_at(bytes, base)?,
                f32_at(bytes, base + 4)?,
                f32_at(bytes, base + 8)?,
                f32_at(bytes, base + 12)?,
            );
        }
    }
    let mut splits = [0.0f32; SHADOW_CASCADES];
    let mut texel_world = [0.0f32; SHADOW_CASCADES];
    let mut inv_span = [0.0f32; SHADOW_CASCADES];
    for c in 0..SHADOW_CASCADES {
        splits[c] = f32_at(bytes, OFF_SPLITS + c * 4)?;
        texel_world[c] = f32_at(bytes, OFF_TEXEL_WORLD + c * 4)?;
        inv_span[c] = f32_at(bytes, OFF_INV_SPAN + c * 4)?;
    }
    let mat_at = |c: usize, row: usize, col: usize| f32_at(bytes, c * 64 + (col * 4 + row) * 4);
    let mut view_proj_rows = std::array::from_fn(|_| Vec::with_capacity(4));
    for (c, rows) in view_proj_rows.iter_mut().enumerate() {
        for r in 0..4 {
            let mut row = Vec::with_capacity(4);
            for k in 0..4 {
                row.push(mat_at(c, r, k)?);
            }
            rows.push(row);
        }
    }
    Ok(ShadowUboDecoded {
        view_proj_rows,
        planes,
        splits,
        texel_world,
        inv_span,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::Vec3;

    #[test]
    fn pack_and_decode_roundtrip() {
        let data = ShadowUniformsData {
            cascade_view_proj: [Mat4::from_translation(Vec3::ONE); SHADOW_CASCADES],
            planes: [Vec4::ONE; 24],
            splits: [1.0, 2.0, 4.0, 8.0],
            camera_forward: [0.0, 0.0, -1.0, 0.0],
            camera_pos: [0.0; 4],
            map_size: 2048.0,
            enabled: 1.0,
            texel_world: [0.5, 1.0, 2.0, 4.0],
            inv_span: [0.25, 0.2, 0.1, 0.05],
        };
        let bytes = pack_shadow_uniforms(&data);
        let decoded = decode_shadow_ubo(&bytes).expect("decode ubo");
        assert_eq!(decoded.splits, [1.0, 2.0, 4.0, 8.0]);
        assert_eq!(decoded.texel_world, [0.5, 1.0, 2.0, 4.0]);
        assert_eq!(decoded.inv_span, [0.25, 0.2, 0.1, 0.05]);
        assert_eq!(decoded.view_proj_rows[0][0][3], 1.0);
        assert_eq!(decoded.planes[3][5], Vec4::ONE);
    }
}
