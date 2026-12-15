//! 光源记录契约：`LightRecord`（64B）与 `LIGHT_*` 常量。Rust 侧 `pack()` 与
//! `cluster_build` / `gbuffer_composite` / `transparent_forward` / `light_sampling` / `estimation`
//! 共同对齐同一 64B 步长。支持点光（[`LIGHT_TYPE_POINT`]）与聚光（[`LIGHT_TYPE_SPOT`]）。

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

/// 一条光源记录（`LightStore::spawn` 的入参，也是 CPU 侧参照）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightRecord {
    /// 世界空间位置（xyz）+ 作用半径（w，米；0 = 死灯）。
    pub pos_radius: [f32; 4],
    /// 颜色（rgb 线性）× 强度（w，candela）。
    pub color_intensity: [f32; 4],
    /// bit0 = shadow；bits 8..15 = type（[`LIGHT_TYPE_POINT`] / [`LIGHT_TYPE_SPOT`]）。
    pub flags: u32,
    /// 聚光内锥角余弦（点光为 0）。
    pub cos_inner: f32,
    /// 聚光外锥角余弦（点光为 0）。
    pub cos_outer: f32,
    /// 聚光照射方向（世界空间单位向量，从灯指向受光面；点光为 0）。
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

    /// 构造聚光灯记录（`dir` 为从灯指向照射目标的单位向量，角度单位弧度）。
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn spot(
        pos: [f32; 3],
        radius: f32,
        color: [f32; 3],
        intensity: f32,
        dir: [f32; 3],
        inner_angle: f32,
        outer_angle: f32,
        shadow: bool,
    ) -> Self {
        let outer = outer_angle.clamp(0.01, std::f32::consts::FRAC_PI_2 - 0.01);
        let inner = inner_angle.clamp(0.0, outer);
        Self {
            pos_radius: [pos[0], pos[1], pos[2], radius],
            color_intensity: [color[0], color[1], color[2], intensity],
            flags: (LIGHT_TYPE_SPOT << LIGHT_TYPE_SHIFT)
                | if shadow { LIGHT_FLAG_SHADOW } else { 0 },
            cos_inner: bevy::math::ops::cos(inner),
            cos_outer: bevy::math::ops::cos(outer),
            dir: [dir[0], dir[1], dir[2], 0.0],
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
