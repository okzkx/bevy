//! 光源记录契约：`LightRecord`（64B）与 `LIGHT_*` 常量。Rust 侧 `pack()` 与三个 WGSL
//! （`cluster_build` / `gbuffer_composite` / `transparent_forward`）的 `array<LightRecord>`
//! 共同对齐同一 64B 步长——改这里要同步改 WGSL。`passes/gi` 的紧凑光源表也复用它。
//!
//! 它是跨 pass 的契约，不是 `LightStore` 的私产：`LightStore`（`LightClusterTable` 的 b1
//! 常驻表）与 `passes/gi` 都消费它，故单独成文件，让消费方只依赖契约、不依赖存储实现。

use crate::common::bytes::{put_u32, put_vec4};

/// 光源存储容量（槽位数）。
pub(crate) const LIGHT_STORE_CAPACITY: u32 = 256;

/// 光源记录字节数：vec4×2 + flags + 垫 = 64B。与 WGSL `LightRecord` 一致——WGSL 侧
/// `_pad: vec3<u32>` 的对齐把步长撑到 64（pad 在 @48），Rust 侧 36..64 保持 0。
pub(crate) const LIGHT_RECORD_SIZE: u64 = 64;

/// 光源类型（flags bits 8..15）：只实现了点光；spot 只预留记录形状（锥体求交未实现）。
pub const LIGHT_TYPE_POINT: u32 = 0;
#[expect(dead_code, reason = "spot 未实现；记录形状预留（type 域契约）")]
pub const LIGHT_TYPE_SPOT: u32 = 1;

pub const LIGHT_FLAG_SHADOW: u32 = 1 << 0;
pub const LIGHT_TYPE_SHIFT: u32 = 8;

/// 一条光源记录（`LightStore::spawn` 的入参，也是 CPU 侧参照）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightRecord {
    /// 世界空间位置（xyz）+ 作用半径（w，米；0 = 死灯，cluster 与着色都跳过）。
    pub pos_radius: [f32; 4],
    /// 颜色（rgb 线性）× 强度（w，candela；曝光换算归消费端）。
    pub color_intensity: [f32; 4],
    /// bit0 = shadow；bits 8..15 = type（[`LIGHT_TYPE_POINT`]）。
    pub flags: u32,
}

impl LightRecord {
    /// 死灯：空槽写进 GPU 的内容。
    pub const DEAD: Self = Self {
        pos_radius: [0.0; 4],
        color_intensity: [0.0; 4],
        flags: 0,
    };

    /// 打包成 64B：pos @0 / color @16 / flags @32，其余字节保持 0。
    #[must_use]
    pub fn pack(&self) -> [u8; LIGHT_RECORD_SIZE as usize] {
        let mut out = [0u8; LIGHT_RECORD_SIZE as usize];
        put_vec4(&mut out, 0, &self.pos_radius);
        put_vec4(&mut out, 16, &self.color_intensity);
        put_u32(&mut out, 32, self.flags);
        out
    }

    #[must_use]
    pub fn light_type(&self) -> u32 {
        (self.flags >> LIGHT_TYPE_SHIFT) & 0xFF
    }
}
