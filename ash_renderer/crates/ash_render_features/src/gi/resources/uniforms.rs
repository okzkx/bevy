//! GI 类型化 UBO 与 GPU 表记录编解码（零手写魔数偏移，编译期 `offset_of!` 锁定布局）。

use bevy::math::{IVec3, Mat4, Vec3};

use ash_common::bytes::{put_f32, put_mat4, put_u32, put_vec4};
use crate::gi::config::volume::{SurfaceCacheConfig, MAX_CASCADES};
use crate::gi::config::{EVICT_AGE, UPDATE_MAX};

/// 每帧 GI UBO 字节数。
pub const GI_UBO_SIZE: u64 = 320;
/// patch 几何记录字节数：位置 vec4 + 法线 vec4。
pub const PATCH_GEOMETRY_SIZE: u64 = 32;
/// patch 辐照度记录字节数：l0 / l1x / l1y / l1z 各 vec4。
pub const PATCH_IRRADIANCE_SIZE: u64 = 64;
/// patch 统计记录字节数：mean + variance + 4 个 u32。
pub const PATCH_STATISTICS_SIZE: u64 = 48;

/// 每帧 GI UBO 的宿主侧结构（打包与解码共用同一份定义）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceCacheUniformsData {
    pub prev_view_proj: Mat4,
    pub target_pos: Vec3,
    pub voxel_min: f32,
    pub res: u32,
    pub cascades: u32,
    pub capacity: u32,
    pub cascade_offsets: [IVec3; MAX_CASCADES],
    pub defrag_waves: u32,
    pub normal_source: u32,
    pub seed_enabled: u32,
    pub bounce_alloc: u32,
    pub frame_index: u32,
    pub evict_age: u32,
    pub bounce_enabled: u32,
    pub update_max: u32,
    pub samples: u32,
    pub warmup: u32,
    pub multi_bounce: u32,
    pub short_hysteresis: f32,
    pub emissive_intensity: f32,
    /// 室外太阳变化平滑响应强度（`[0.0, 1.0]`，打包入 `estimation_f.z`）。
    pub sun_response: f32,
    /// 场景/局部光源变化响应强度（`[0.0, 1.0]`，打包入 `estimation_f.w`）。
    pub scene_response: f32,
    pub light_count: u32,
    pub light_sample_count: u32,
    pub estimation_stride: u32,
    pub estimation_active: u32,
    pub scene_gate: [u32; 4],
}

/// WGSL `GiUniforms` 布局镜像（编译期静态断言锁定每段字节偏移）。
#[repr(C)]
struct SurfaceCacheUniformsLayout {
    prev_view_proj: [f32; 16],
    target_pos: [f32; 4],
    volume: [f32; 4],
    cascade_offsets: [[i32; 4]; MAX_CASCADES],
    ring: [u32; 4],
    frame: [u32; 4],
    estimation: [u32; 4],
    estimation_f: [f32; 4],
    estimation_l: [u32; 4],
    scene_gate: [u32; 4],
}

const OFF_PREV_VIEW_PROJ: usize = std::mem::offset_of!(SurfaceCacheUniformsLayout, prev_view_proj);
const OFF_TARGET_POS: usize = std::mem::offset_of!(SurfaceCacheUniformsLayout, target_pos);
const OFF_VOLUME: usize = std::mem::offset_of!(SurfaceCacheUniformsLayout, volume);
const OFF_CASCADES: usize = std::mem::offset_of!(SurfaceCacheUniformsLayout, cascade_offsets);
const OFF_RING: usize = std::mem::offset_of!(SurfaceCacheUniformsLayout, ring);
const OFF_FRAME: usize = std::mem::offset_of!(SurfaceCacheUniformsLayout, frame);
const OFF_ESTIMATION: usize = std::mem::offset_of!(SurfaceCacheUniformsLayout, estimation);
const OFF_ESTIMATION_F: usize = std::mem::offset_of!(SurfaceCacheUniformsLayout, estimation_f);
const OFF_ESTIMATION_L: usize = std::mem::offset_of!(SurfaceCacheUniformsLayout, estimation_l);
const OFF_SCENE_GATE: usize = std::mem::offset_of!(SurfaceCacheUniformsLayout, scene_gate);

const _: () = {
    assert!(OFF_PREV_VIEW_PROJ == 0);
    assert!(OFF_TARGET_POS == 64);
    assert!(OFF_VOLUME == 80);
    assert!(OFF_CASCADES == 96);
    assert!(OFF_RING == 224);
    assert!(OFF_FRAME == 240);
    assert!(OFF_ESTIMATION == 256);
    assert!(OFF_ESTIMATION_F == 272);
    assert!(OFF_ESTIMATION_L == 288);
    assert!(OFF_SCENE_GATE == 304);
    assert!(std::mem::size_of::<SurfaceCacheUniformsLayout>() == GI_UBO_SIZE as usize);
};

/// 打包 [`SurfaceCacheUniformsData`] 为 320B 小端 uniform 字节。
#[must_use]
pub fn pack_surface_cache_uniforms(d: &SurfaceCacheUniformsData) -> [u8; GI_UBO_SIZE as usize] {
    let mut out = [0u8; GI_UBO_SIZE as usize];
    put_mat4(&mut out, OFF_PREV_VIEW_PROJ, &d.prev_view_proj);
    put_vec4(
        &mut out,
        OFF_TARGET_POS,
        &[d.target_pos.x, d.target_pos.y, d.target_pos.z, 0.0],
    );
    put_vec4(
        &mut out,
        OFF_VOLUME,
        &[
            d.voxel_min,
            d.res as f32,
            d.cascades as f32,
            d.capacity as f32,
        ],
    );
    for (i, offset) in d.cascade_offsets.iter().enumerate() {
        let base = OFF_CASCADES + i * 16;
        put_u32(&mut out, base, offset.x as u32);
        put_u32(&mut out, base + 4, offset.y as u32);
        put_u32(&mut out, base + 8, offset.z as u32);
    }
    put_u32(&mut out, OFF_RING, d.defrag_waves);
    put_u32(&mut out, OFF_RING + 4, d.normal_source);
    put_u32(&mut out, OFF_RING + 8, d.seed_enabled);
    put_u32(&mut out, OFF_RING + 12, d.bounce_alloc);
    put_u32(&mut out, OFF_FRAME, d.frame_index);
    put_u32(&mut out, OFF_FRAME + 4, d.evict_age);
    put_u32(&mut out, OFF_FRAME + 8, d.bounce_enabled);
    put_u32(&mut out, OFF_FRAME + 12, d.update_max);
    put_u32(&mut out, OFF_ESTIMATION, d.samples);
    put_u32(&mut out, OFF_ESTIMATION + 4, d.warmup);
    put_u32(&mut out, OFF_ESTIMATION + 8, d.multi_bounce);
    put_u32(&mut out, OFF_ESTIMATION + 12, 0);
    put_f32(&mut out, OFF_ESTIMATION_F, d.short_hysteresis);
    put_f32(&mut out, OFF_ESTIMATION_F + 4, d.emissive_intensity);
    put_f32(&mut out, OFF_ESTIMATION_F + 8, d.sun_response);
    put_f32(&mut out, OFF_ESTIMATION_F + 12, d.scene_response);
    put_u32(&mut out, OFF_ESTIMATION_L, d.light_count);
    put_u32(&mut out, OFF_ESTIMATION_L + 4, d.light_sample_count);
    put_u32(&mut out, OFF_ESTIMATION_L + 8, d.estimation_stride);
    put_u32(&mut out, OFF_ESTIMATION_L + 12, d.estimation_active);
    for (i, &val) in d.scene_gate.iter().enumerate() {
        put_u32(&mut out, OFF_SCENE_GATE + i * 4, val);
    }
    out
}

/// 从 320B 小端 uniform 字节解码 [`SurfaceCacheUniformsData`]（BRP 诊断零手写偏移）。
#[must_use]
pub fn unpack_surface_cache_uniforms(bytes: &[u8]) -> Option<SurfaceCacheUniformsData> {
    if bytes.len() < GI_UBO_SIZE as usize {
        return None;
    }
    let u32_at = |off: usize| -> u32 {
        u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
    };
    let f32_at = |off: usize| -> f32 { f32::from_bits(u32_at(off)) };
    let mut mat = [0.0f32; 16];
    for (i, slot) in mat.iter_mut().enumerate() {
        *slot = f32_at(OFF_PREV_VIEW_PROJ + i * 4);
    }
    let mut cascade_offsets = [IVec3::ZERO; MAX_CASCADES];
    for (i, slot) in cascade_offsets.iter_mut().enumerate() {
        let base = OFF_CASCADES + i * 16;
        *slot = IVec3::new(
            u32_at(base) as i32,
            u32_at(base + 4) as i32,
            u32_at(base + 8) as i32,
        );
    }
    Some(SurfaceCacheUniformsData {
        prev_view_proj: Mat4::from_cols_array(&mat),
        target_pos: Vec3::new(
            f32_at(OFF_TARGET_POS),
            f32_at(OFF_TARGET_POS + 4),
            f32_at(OFF_TARGET_POS + 8),
        ),
        voxel_min: f32_at(OFF_VOLUME),
        res: f32_at(OFF_VOLUME + 4) as u32,
        cascades: f32_at(OFF_VOLUME + 8) as u32,
        capacity: f32_at(OFF_VOLUME + 12) as u32,
        cascade_offsets,
        defrag_waves: u32_at(OFF_RING),
        normal_source: u32_at(OFF_RING + 4),
        seed_enabled: u32_at(OFF_RING + 8),
        bounce_alloc: u32_at(OFF_RING + 12),
        frame_index: u32_at(OFF_FRAME),
        evict_age: u32_at(OFF_FRAME + 4),
        bounce_enabled: u32_at(OFF_FRAME + 8),
        update_max: u32_at(OFF_FRAME + 12),
        samples: u32_at(OFF_ESTIMATION),
        warmup: u32_at(OFF_ESTIMATION + 4),
        multi_bounce: u32_at(OFF_ESTIMATION + 8),
        short_hysteresis: f32_at(OFF_ESTIMATION_F),
        emissive_intensity: f32_at(OFF_ESTIMATION_F + 4),
        sun_response: f32_at(OFF_ESTIMATION_F + 8),
        scene_response: f32_at(OFF_ESTIMATION_F + 12),
        light_count: u32_at(OFF_ESTIMATION_L),
        light_sample_count: u32_at(OFF_ESTIMATION_L + 4),
        estimation_stride: u32_at(OFF_ESTIMATION_L + 8),
        estimation_active: u32_at(OFF_ESTIMATION_L + 12),
        scene_gate: [
            u32_at(OFF_SCENE_GATE),
            u32_at(OFF_SCENE_GATE + 4),
            u32_at(OFF_SCENE_GATE + 8),
            u32_at(OFF_SCENE_GATE + 12),
        ],
    })
}

/// 按当前表面缓存规格构造确定性初值 UBO（避免建表规格与种子 UBO 脱节）。
#[must_use]
pub fn initial_uniforms_for(config: SurfaceCacheConfig) -> SurfaceCacheUniformsData {
    SurfaceCacheUniformsData {
        prev_view_proj: Mat4::IDENTITY,
        target_pos: Vec3::ZERO,
        voxel_min: config.voxel_min,
        res: config.res,
        cascades: config.cascades,
        capacity: config.capacity,
        cascade_offsets: [IVec3::ZERO; MAX_CASCADES],
        defrag_waves: 2,
        normal_source: 0,
        seed_enabled: 3,
        bounce_alloc: 0,
        frame_index: 0,
        evict_age: EVICT_AGE,
        bounce_enabled: 0,
        update_max: UPDATE_MAX,
        samples: 2,
        warmup: 4,
        multi_bounce: 1,
        short_hysteresis: 0.85,
        emissive_intensity: 1.0,
        sun_response: 0.0,
        scene_response: 0.0,
        light_count: 0,
        light_sample_count: 0,
        estimation_stride: 1,
        estimation_active: 0,
        scene_gate: [0, 0, 0, 0],
    }
}

/// 类型化解码：`PatchGeometry`（32B）。
#[derive(Clone, Copy, Debug, Default)]
pub struct PatchGeometryRecord {
    pub position: [f32; 3],
    pub normal: [f32; 3],
}

impl PatchGeometryRecord {
    #[must_use]
    pub fn decode(raw: &[u8; PATCH_GEOMETRY_SIZE as usize]) -> Self {
        let f = |off: usize| f32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
        Self {
            position: [f(0), f(4), f(8)],
            normal: [f(16), f(20), f(24)],
        }
    }
}

/// 类型化解码：`PatchStatistics`（48B，`mean.w` 存放直射太阳暴露权重 `sun_exposure`）。
#[derive(Clone, Copy, Debug, Default)]
pub struct PatchStatisticsRecord {
    pub mean: [f32; 3],
    pub sun_exposure: f32,
    pub variance: [f32; 3],
    pub state: u32,
    pub request: u32,
    pub update_count: u32,
    pub heartbeat: u32,
}

impl PatchStatisticsRecord {
    #[must_use]
    pub fn decode(raw: &[u8; PATCH_STATISTICS_SIZE as usize]) -> Self {
        let u = |off: usize| u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
        let f = |off: usize| f32::from_bits(u(off));
        Self {
            mean: [f(0), f(4), f(8)],
            sun_exposure: f(12),
            variance: [f(16), f(20), f(24)],
            state: u(32),
            request: u(36),
            update_count: u(40),
            heartbeat: u(44),
        }
    }

    #[must_use]
    pub fn rank(self) -> u32 {
        self.state & 0xFF
    }
}

/// 类型化解码：`PatchIrradiance`（64B）。
#[derive(Clone, Copy, Debug, Default)]
pub struct PatchIrradianceRecord {
    pub l0: [f32; 3],
    pub l1x: [f32; 3],
    pub l1y: [f32; 3],
    pub l1z: [f32; 3],
    pub w: [f32; 4],
}

impl PatchIrradianceRecord {
    #[must_use]
    pub fn decode(raw: &[u8; PATCH_IRRADIANCE_SIZE as usize]) -> Self {
        let f = |off: usize| f32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
        Self {
            l0: [f(0), f(4), f(8)],
            l1x: [f(16), f(20), f(24)],
            l1y: [f(32), f(36), f(40)],
            l1z: [f(48), f(52), f(56)],
            w: [f(12), f(28), f(44), f(60)],
        }
    }

    #[must_use]
    pub fn evaluate(self, normal: [f32; 3]) -> [f32; 3] {
        [0, 1, 2].map(|i| {
            (self.l0[i]
                + self.l1x[i] * normal[0]
                + self.l1y[i] * normal[1]
                + self.l1z[i] * normal[2])
                .max(0.0)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniforms_pack_and_unpack_roundtrip_at_documented_offsets() {
        let mut data = initial_uniforms_for(SurfaceCacheConfig::default());
        assert_eq!(data.evict_age, EVICT_AGE);
        assert_eq!(data.update_max, UPDATE_MAX);
        data.cascade_offsets[0] = IVec3::new(-3, 4, 5);
        data.cascade_offsets[3] = IVec3::new(7, -8, 9);
        data.defrag_waves = 2;
        data.normal_source = 1;
        data.seed_enabled = 3;
        data.bounce_alloc = 1;
        data.frame_index = 123;
        data.evict_age = EVICT_AGE;
        data.bounce_enabled = 1;
        data.update_max = UPDATE_MAX;
        data.sun_response = 0.25;
        data.scene_response = 0.15;
        data.scene_gate = [1, UPDATE_MAX, 5, 0];
        let bytes = pack_surface_cache_uniforms(&data);
        let decoded = unpack_surface_cache_uniforms(&bytes).expect("320B 应能完整解码");
        assert_eq!(decoded, data);
        let word = |off: usize| u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        assert_eq!(word(OFF_RING + 12), 1);
        assert_eq!(word(OFF_FRAME), 123);
        assert_eq!(word(OFF_ESTIMATION + 12), 0);
    }
}
