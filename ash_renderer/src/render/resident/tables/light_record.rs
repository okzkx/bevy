//! 光源记录契约：`LightRecord`（64B）、`SpotLightDesc`、`offset_of!` 编译期互证与 `LIGHT_*` 常量。
//! Rust 侧 `pack()` 与 `cluster_build` / `gbuffer_composite` / `transparent_forward` /
//! `light_sampling` / `estimation` 共同对齐同一 64B 步长。支持点光与聚光。

use crate::common::bytes::{put_f32, put_u32, put_vec4};

/// 光源存储容量（槽位数）。
pub(crate) const LIGHT_STORE_CAPACITY: u32 = 256;

/// 光源记录字节数（64B）：
/// `pos_radius @0` / `color_intensity @16` / `flags @32` / `cos_inner @36` / `cos_outer @40` /
/// `_pad0 @44` / `dir @48`。
pub(crate) const LIGHT_RECORD_SIZE: u64 = 64;

/// 点光源（全向 4π 立体角）。
pub const LIGHT_TYPE_POINT: u32 = 0;
/// 聚光灯（沿 `dir` 发射，内锥角 `cos_inner` / 外锥角 `cos_outer`）。
pub const LIGHT_TYPE_SPOT: u32 = 1;

pub const LIGHT_FLAG_SHADOW: u32 = 1 << 0;
pub const LIGHT_TYPE_SHIFT: u32 = 8;

/// 聚光灯构造描述（替代 8 参裸参数，消除 `too_many_arguments`）。
#[derive(Clone, Copy, Debug)]
pub struct SpotLightDesc {
    pub pos: [f32; 3],
    pub radius: f32,
    pub color: [f32; 3],
    pub intensity: f32,
    /// 从灯指向照射目标的世界空间单位向量。
    pub dir: [f32; 3],
    /// 内锥半角（弧度）。
    pub inner_angle: f32,
    /// 外锥半角（弧度）。
    pub outer_angle: f32,
    pub shadow: bool,
}

#[repr(C)]
struct LightRecordLayout {
    pos_radius: [f32; 4],
    color_intensity: [f32; 4],
    flags: u32,
    cos_inner: f32,
    cos_outer: f32,
    _pad0: u32,
    dir: [f32; 4],
}

const _: () = {
    assert!(std::mem::offset_of!(LightRecordLayout, pos_radius) == 0);
    assert!(std::mem::offset_of!(LightRecordLayout, color_intensity) == 16);
    assert!(std::mem::offset_of!(LightRecordLayout, flags) == 32);
    assert!(std::mem::offset_of!(LightRecordLayout, cos_inner) == 36);
    assert!(std::mem::offset_of!(LightRecordLayout, cos_outer) == 40);
    assert!(std::mem::offset_of!(LightRecordLayout, _pad0) == 44);
    assert!(std::mem::offset_of!(LightRecordLayout, dir) == 48);
    assert!(std::mem::size_of::<LightRecordLayout>() as u64 == LIGHT_RECORD_SIZE);
};

/// 一条光源记录（`LightStore::spawn` 的入参，也是 CPU 侧参照）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightRecord {
    pub pos_radius: [f32; 4],
    pub color_intensity: [f32; 4],
    pub flags: u32,
    pub cos_inner: f32,
    pub cos_outer: f32,
    pub dir: [f32; 4],
}

impl LightRecord {
    /// 死灯：空槽写进 GPU 的内容（全零 64B）。
    pub const DEAD: Self = Self {
        pos_radius: [0.0; 4],
        color_intensity: [0.0; 4],
        flags: 0,
        cos_inner: 0.0,
        cos_outer: 0.0,
        dir: [0.0; 4],
    };

    /// 构造点光源记录。
    #[must_use]
    pub fn point(pos: [f32; 3], radius: f32, color: [f32; 3], intensity: f32, shadow: bool) -> Self {
        Self {
            pos_radius: [pos[0], pos[1], pos[2], radius],
            color_intensity: [color[0], color[1], color[2], intensity],
            flags: (LIGHT_TYPE_POINT << LIGHT_TYPE_SHIFT)
                | if shadow { LIGHT_FLAG_SHADOW } else { 0 },
            cos_inner: 0.0,
            cos_outer: 0.0,
            dir: [0.0; 4],
        }
    }

    /// 构造聚光灯记录。
    #[must_use]
    pub fn spot(desc: SpotLightDesc) -> Self {
        let outer = desc
            .outer_angle
            .clamp(0.01, std::f32::consts::FRAC_PI_2 - 0.01);
        let inner = desc.inner_angle.clamp(0.0, outer);
        Self {
            pos_radius: [desc.pos[0], desc.pos[1], desc.pos[2], desc.radius],
            color_intensity: [desc.color[0], desc.color[1], desc.color[2], desc.intensity],
            flags: (LIGHT_TYPE_SPOT << LIGHT_TYPE_SHIFT)
                | if desc.shadow { LIGHT_FLAG_SHADOW } else { 0 },
            cos_inner: bevy::math::ops::cos(inner),
            cos_outer: bevy::math::ops::cos(outer),
            dir: [desc.dir[0], desc.dir[1], desc.dir[2], 0.0],
        }
    }

    /// 打包成 64B：pos @0 / color @16 / flags @32 / cos_inner @36 / cos_outer @40 / dir @48。
    #[must_use]
    pub fn pack(&self) -> [u8; LIGHT_RECORD_SIZE as usize] {
        let mut out = [0u8; LIGHT_RECORD_SIZE as usize];
        put_vec4(&mut out, 0, &self.pos_radius);
        put_vec4(&mut out, 16, &self.color_intensity);
        put_u32(&mut out, 32, self.flags);
        put_f32(&mut out, 36, self.cos_inner);
        put_f32(&mut out, 40, self.cos_outer);
        put_vec4(&mut out, 48, &self.dir);
        out
    }

    #[must_use]
    pub fn light_type(&self) -> u32 {
        (self.flags >> LIGHT_TYPE_SHIFT) & 0xFF
    }
}
