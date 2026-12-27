//! 每帧 UBO（352B）的 ABI 常量、数据结构、编译期偏移断言与 `pack`/`unpack` 编解码。
//! 跨端布局与 `shaders/common/core/frame.wgsl` 及 `HOST_LAYOUT_GATE` 三方互证。

use bevy::math::Mat4;

use ash_common::bytes::{
    put_f32, put_mat4, put_u32, put_u32s, put_vec4, read_f32_le, read_u32_le,
};
use crate::error::{Result, VulkanError};

/// 每帧 UBO 字节数（set1 b0；偏移见 `FrameUniformTableLayout` 静态断言）。
pub const FRAME_UBO_SIZE: u64 = 352;

/// UBO `mode` 字段取值（语义见 `gbuffer_composite.wgsl`）。
pub const FRAME_MODE_LAMBERT: u32 = 0;
pub const FRAME_MODE_UNLIT: u32 = 1;
pub const FRAME_MODE_NORMAL: u32 = 2;
pub const FRAME_MODE_POSITION: u32 = 3;
pub const FRAME_MODE_METALLIC: u32 = 4;
pub const FRAME_MODE_ROUGHNESS: u32 = 5;
pub const FRAME_MODE_AO: u32 = 6;
pub const FRAME_MODE_REFLECTANCE: u32 = 7;
pub const FRAME_MODE_DEPTH: u32 = 8;
pub const FRAME_MODE_IBL_DIFFUSE: u32 = 9;
pub const FRAME_MODE_IBL_SPECULAR: u32 = 10;
pub const FRAME_MODE_PROBE_BUCKETS: u32 = 11;
pub const FRAME_MODE_SSAO: u32 = 12;

/// 无方向光时的占位方向（xyz 已是合法方向，避免归一化出 NaN；灯色全零）。
pub const PLACEHOLDER_DIR_TO_LIGHT: [f32; 4] = [0.5, 1.0, 0.3, 0.0];

/// 每帧 UBO 的宿主侧数据（`draw_frame` 组装，[`pack_frame_uniforms`] / [`unpack_frame_uniforms`] 编解码）。
#[derive(Clone, Debug, PartialEq)]
pub struct FrameUniformsData {
    pub view_proj: Mat4,
    pub inv_view_proj: Mat4,
    pub dir_to_light: [f32; 4],
    pub ambient_color: [f32; 4],
    pub light_color: [f32; 4],
    pub mode: u32,
    pub sky_enabled: u32,
    pub sky_intensity: f32,
    pub camera_pos: [f32; 4],
    pub sky_rayleigh: [f32; 4],
    pub sky_mie: [f32; 4],
    pub sky_ozone: [f32; 4],
    pub sky_geo: [f32; 4],
    pub sky_ground: [f32; 4],
    pub sky_sun: [f32; 4],
    pub ibl_enabled: u32,
    pub ibl_mode: u32,
    pub ibl_intensity: f32,
    pub direct_ao_strength: f32,
    pub sky_uniform: [f32; 4],
    pub scgi: [u32; 4],
}

#[repr(C)]
struct FrameUniformTableLayout {
    view_proj: [f32; 16],
    dir_to_light: [f32; 4],
    ambient_color: [f32; 4],
    light_color: [f32; 4],
    mode: u32,
    sky_enabled: u32,
    sky_intensity: f32,
    _pad: u32,
    inv_view_proj: [f32; 16],
    camera_pos: [f32; 4],
    sky_rayleigh: [f32; 4],
    sky_mie: [f32; 4],
    sky_ozone: [f32; 4],
    sky_geo: [f32; 4],
    sky_ground: [f32; 4],
    sky_sun: [f32; 4],
    ibl_enabled: u32,
    ibl_mode: u32,
    ibl_intensity: f32,
    direct_ao_strength: f32,
    sky_uniform: [f32; 4],
    scgi: [u32; 4],
}

const _: () = {
    assert!(std::mem::offset_of!(FrameUniformTableLayout, view_proj) == 0);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, dir_to_light) == 64);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, ambient_color) == 80);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, light_color) == 96);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, mode) == 112);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, sky_enabled) == 116);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, sky_intensity) == 120);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, inv_view_proj) == 128);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, camera_pos) == 192);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, sky_rayleigh) == 208);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, sky_mie) == 224);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, sky_ozone) == 240);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, sky_geo) == 256);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, sky_ground) == 272);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, sky_sun) == 288);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, ibl_enabled) == 304);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, ibl_mode) == 308);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, ibl_intensity) == 312);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, direct_ao_strength) == 316);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, sky_uniform) == 320);
    assert!(std::mem::offset_of!(FrameUniformTableLayout, scgi) == 336);
    assert!(std::mem::size_of::<FrameUniformTableLayout>() == 352);
    assert!(FRAME_UBO_SIZE == 352);
};

/// [`FrameUniformsData`] → 352B uniform 字节（偏移见 `FrameUniformTableLayout`）。
#[must_use]
pub fn pack_frame_uniforms(d: &FrameUniformsData) -> [u8; FRAME_UBO_SIZE as usize] {
    let mut out = [0u8; FRAME_UBO_SIZE as usize];
    put_mat4(&mut out, 0, &d.view_proj);
    put_vec4(&mut out, 64, &d.dir_to_light);
    put_vec4(&mut out, 80, &d.ambient_color);
    put_vec4(&mut out, 96, &d.light_color);
    put_u32(&mut out, 112, d.mode);
    put_u32(&mut out, 116, d.sky_enabled);
    put_f32(&mut out, 120, d.sky_intensity);
    put_mat4(&mut out, 128, &d.inv_view_proj);
    put_vec4(&mut out, 192, &d.camera_pos);
    put_vec4(&mut out, 208, &d.sky_rayleigh);
    put_vec4(&mut out, 224, &d.sky_mie);
    put_vec4(&mut out, 240, &d.sky_ozone);
    put_vec4(&mut out, 256, &d.sky_geo);
    put_vec4(&mut out, 272, &d.sky_ground);
    put_vec4(&mut out, 288, &d.sky_sun);
    put_u32(&mut out, 304, d.ibl_enabled);
    put_u32(&mut out, 308, d.ibl_mode);
    put_f32(&mut out, 312, d.ibl_intensity);
    put_f32(&mut out, 316, d.direct_ao_strength);
    put_vec4(&mut out, 320, &d.sky_uniform);
    put_u32s(&mut out, 336, &d.scgi);
    out
}

/// 从 352B 帧 UBO 字节解包强类型 [`FrameUniformsData`]（消除诊断端硬编码偏移）。
///
/// # Errors
/// 输入切片长度小于 [`FRAME_UBO_SIZE`]。
pub fn unpack_frame_uniforms(bytes: &[u8]) -> Result<FrameUniformsData> {
    if bytes.len() < FRAME_UBO_SIZE as usize {
        return Err(VulkanError::Contract(format!(
            "帧 UBO 解包越界：期望至少 {FRAME_UBO_SIZE}B，实际 {}B",
            bytes.len()
        )));
    }
    let read_mat4 = |base: usize| -> Result<Mat4> {
        let mut cols = [0.0f32; 16];
        for (i, dst) in cols.iter_mut().enumerate() {
            *dst = read_f32_le(bytes, base + i * 4)
                .ok_or_else(|| VulkanError::Contract("帧 UBO 矩阵解包越界".into()))?;
        }
        Ok(Mat4::from_cols_array(&cols))
    };
    let read_vec4 = |base: usize| -> Result<[f32; 4]> {
        Ok([
            read_f32_le(bytes, base).ok_or_else(|| VulkanError::Contract("帧 UBO vec4 越界".into()))?,
            read_f32_le(bytes, base + 4).ok_or_else(|| VulkanError::Contract("帧 UBO vec4 越界".into()))?,
            read_f32_le(bytes, base + 8).ok_or_else(|| VulkanError::Contract("帧 UBO vec4 越界".into()))?,
            read_f32_le(bytes, base + 12).ok_or_else(|| VulkanError::Contract("帧 UBO vec4 越界".into()))?,
        ])
    };
    let read_u32 = |offset: usize| -> Result<u32> {
        read_u32_le(bytes, offset).ok_or_else(|| VulkanError::Contract("帧 UBO u32 越界".into()))
    };
    let read_f32 = |offset: usize| -> Result<f32> {
        read_f32_le(bytes, offset).ok_or_else(|| VulkanError::Contract("帧 UBO f32 越界".into()))
    };
    Ok(FrameUniformsData {
        view_proj: read_mat4(0)?,
        dir_to_light: read_vec4(64)?,
        ambient_color: read_vec4(80)?,
        light_color: read_vec4(96)?,
        mode: read_u32(112)?,
        sky_enabled: read_u32(116)?,
        sky_intensity: read_f32(120)?,
        inv_view_proj: read_mat4(128)?,
        camera_pos: read_vec4(192)?,
        sky_rayleigh: read_vec4(208)?,
        sky_mie: read_vec4(224)?,
        sky_ozone: read_vec4(240)?,
        sky_geo: read_vec4(256)?,
        sky_ground: read_vec4(272)?,
        sky_sun: read_vec4(288)?,
        ibl_enabled: read_u32(304)?,
        ibl_mode: read_u32(308)?,
        ibl_intensity: read_f32(312)?,
        direct_ao_strength: read_f32(316)?,
        sky_uniform: read_vec4(320)?,
        scgi: [
            read_u32(336)?,
            read_u32(340)?,
            read_u32(344)?,
            read_u32(348)?,
        ],
    })
}

/// 建表初值（identity 矩阵、占位灯光、Lambert、天空关）。
pub(super) fn identity_frame_uniforms() -> FrameUniformsData {
    FrameUniformsData {
        view_proj: Mat4::IDENTITY,
        inv_view_proj: Mat4::IDENTITY,
        dir_to_light: PLACEHOLDER_DIR_TO_LIGHT,
        ambient_color: [0.0; 4],
        light_color: [0.0; 4],
        mode: FRAME_MODE_LAMBERT,
        sky_enabled: 0,
        sky_intensity: 0.0,
        camera_pos: [0.0; 4],
        sky_rayleigh: [0.0; 4],
        sky_mie: [0.0; 4],
        sky_ozone: [0.0; 4],
        sky_geo: [0.0; 4],
        sky_ground: [0.0; 4],
        sky_sun: [0.0; 4],
        ibl_enabled: 0,
        ibl_mode: 0,
        ibl_intensity: 0.0,
        direct_ao_strength: 0.0,
        sky_uniform: [0.0; 4],
        scgi: [0, 1.0_f32.to_bits(), 1.0_f32.to_bits(), 1.0_f32.to_bits()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::Vec3;

    #[test]
    fn frame_uniforms_pack_unpack_roundtrip_and_rejects_short() {
        let data = FrameUniformsData {
            view_proj: Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0)),
            inv_view_proj: Mat4::from_scale(Vec3::new(0.5, 2.0, 4.0)),
            dir_to_light: [0.0, 1.0, 0.0, 0.0],
            ambient_color: [0.1, 0.2, 0.3, 0.0],
            light_color: [10.0, 9.0, 8.0, 0.0],
            mode: FRAME_MODE_NORMAL,
            sky_enabled: 1,
            sky_intensity: 1.5,
            camera_pos: [4.0, 5.0, 6.0, 1.0],
            sky_rayleigh: [1.0, 2.0, 3.0, 8000.0],
            sky_mie: [0.1, 1200.0, 0.8, 0.0],
            sky_ozone: [0.2, 0.3, 0.4, 0.0],
            sky_geo: [6.36e6, 6.46e6, 25000.0, 30000.0],
            sky_ground: [0.3, 0.3, 0.3, 0.0],
            sky_sun: [20.0, 0.0046, 0.0, 0.0],
            ibl_enabled: 1,
            ibl_mode: 1,
            ibl_intensity: 0.9,
            direct_ao_strength: 0.35,
            sky_uniform: [0.5, 0.6, 0.7, 1.0],
            scgi: [1, 1.25f32.to_bits(), 0.75f32.to_bits(), 0],
        };
        let bytes = pack_frame_uniforms(&data);
        assert_eq!(bytes.len(), FRAME_UBO_SIZE as usize);
        let decoded = unpack_frame_uniforms(&bytes).unwrap();
        assert_eq!(decoded, data);
        assert!(unpack_frame_uniforms(&bytes[..351]).is_err());
    }
}
