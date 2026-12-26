//! 实例表记录族 ABI 常量、布局镜像断言与 `pack_*` / `decode_*` 编解码。
//!
//! 跨端布局与 `shaders/common/core/instance.wgsl` 逐字节同序，并由 `HOST_LAYOUT_GATE`
//! 在编译期互证。本模块纯 CPU，不碰 Vulkan 句柄。

use bevy::material::AlphaMode;
use bevy::math::Mat4;
use bevy::prelude::{Handle, Image};

use ash_common::bytes::{
    put_f32s, put_mat4, put_u32, put_u32s, put_vec4, read_f32_le, read_i32_le, read_u32_le,
};
use ash_common::material::AshMaterial;

use crate::resident::assets::image_cache::ImageCache;
use super::bindless_texture_table::BindlessTextureTable;

/// 对象表容量（实例槽数）：131072 ≥ 10 万实例压测档，用尽报错不截断。
pub const OBJECT_TABLE_CAPACITY: u32 = 1 << 17;
/// 材质槽容量（唯一材质数上界；只增不回收）。
pub const MATERIAL_TABLE_CAPACITY: u32 = 1 << 16;

/// 对象记录字节数（与 WGSL `ObjectRecord` 一致）。
pub const OBJECT_RECORD_SIZE: u64 = 48;
/// 模型环步长（mat4x4f），按实例槽索引。
pub const MODEL_STRIDE: u64 = 64;
/// 材质记录字节数（vec4 + PBR 标量 ×3 + 贴图槽 ×5 + 采样器 + alpha 模式/阈值 + 自发光 vec4）。
pub const MATERIAL_RECORD_SIZE: u64 = 80;

/// 材质 alpha 模式（与 shader `MaterialRecord.alpha_mode` 同值域）。
pub const ALPHA_MODE_OPAQUE: u32 = 0;
/// 镂空：片元 alpha 低于阈值即丢弃。
pub const ALPHA_MODE_MASK: u32 = 1;
/// 混合：进透明层。
pub const ALPHA_MODE_BLEND: u32 = 2;

/// 材质标志位（落 `MaterialRecord.flags` @ 60）：bit0 = 双面渲染（来自 `AshMaterial.double_sided`）。
pub const MATERIAL_FLAG_DOUBLE_SIDED: u32 = 1;

/// 贴图槽缺席哨兵：材质没挂该贴图时写本值，shader 跳过采样（base_color 总是有槽，
/// 缺图时用 fallback 白图，不用本哨兵）。
pub const NO_TEXTURE_INDEX: u32 = u32::MAX;
/// 剔除可见标记字节数（u32/实例槽）。
pub const MARK_SIZE: u64 = 4;
/// 遮挡标记字节数（u32/实例槽）。
pub const OCC_MARK_SIZE: u64 = 4;
/// indirect 命令字节数：`VkDrawIndexedIndirectCommand` 五个 32 位字（与 WGSL `IndirectCommand` 一致）。
pub const INDIRECT_COMMAND_SIZE: u64 = 20;
/// 在场环条目字节数（u32 实例槽号）。
pub const PRESENCE_ENTRY_SIZE: u64 = 4;
/// 每实例槽的 LOD 档数：0 = 基准 mesh（与对象记录相同），1..3 = 渐粗变体或缺席（真源收在底座契约）。
pub use crate::core::contracts::lod::MAX_LOD_LEVELS;
/// LOD 变体条目字节数：first_index/index_count/vertex_base 三个 u32；`index_count = 0` 表示该档未驻留。
pub const LOD_ENTRY_SIZE: u64 = 12;
/// LOD 变体表步长（每实例槽 [`MAX_LOD_LEVELS`] 条，按槽号直接寻址）。
pub const LOD_TABLE_STRIDE: u64 = LOD_ENTRY_SIZE * MAX_LOD_LEVELS as u64;
/// LOD 档位环字节数（u32/实例槽，选档 compute 写的本帧档位）。
pub const LOD_LEVEL_SIZE: u64 = 4;
/// 缺口标记环字节数（u32/实例槽位图：bit L = 该槽选中档 L 未驻留）。
pub const GAP_MARK_SIZE: u64 = 4;
/// 每实例槽的 BLAS 地址条目字节数（u64：锚档资产的 BLAS 设备地址；0 = 未就绪）。
pub const BLAS_ADDRESS_SIZE: u64 = 8;
/// TLAS 实例数组条目字节数（`VkAccelerationStructureInstanceKHR` 的字节镜像）。
pub const TLAS_INSTANCE_SIZE: u64 = 64;

/// 材质的 alpha 与标志分类结果（模式 + 裁切阈值 + 标志位），与 GPU 记录同域。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaterialAlpha {
    pub mode: u32,
    pub cutoff: f32,
    pub flags: u32,
}

/// 解码后的对象表记录（48B）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectRecordData {
    pub first_index: u32,
    pub index_count: u32,
    pub vertex_base: u32,
    pub material_index: u32,
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
}

/// 解码后的材质记录（80B）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaterialRecordData {
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub perceptual_roughness: f32,
    pub reflectance: f32,
    pub tex_emissive: u32,
    pub tex_slots: [u32; 4],
    pub sampler_index: u32,
    pub alpha: MaterialAlpha,
    pub emissive: [f32; 4],
}

/// 解码后的 LOD 变体条目（12B）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LodEntryData {
    pub first_index: u32,
    pub index_count: u32,
    pub vertex_base: u32,
}

/// 解码后的 `VkDrawIndexedIndirectCommand` 条目（20B）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndirectCommandData {
    pub index_count: u32,
    pub instance_count: u32,
    pub first_index: u32,
    pub vertex_offset: i32,
    pub first_instance: u32,
}

/// 材质 alpha 分类（CPU 侧唯一口径，GPU 记录与透明层筛选同源）。
///
/// blend 族统一按混合处理。`AlphaToCoverage` 在单采样下退化为 `Mask(0.5)`（Bevy 同义）。
pub fn material_alpha_fields(material: &AshMaterial) -> MaterialAlpha {
    let flags = if material.double_sided {
        MATERIAL_FLAG_DOUBLE_SIDED
    } else {
        0
    };
    match material.alpha_mode {
        AlphaMode::Mask(cutoff) => MaterialAlpha {
            mode: ALPHA_MODE_MASK,
            cutoff,
            flags,
        },
        AlphaMode::AlphaToCoverage => MaterialAlpha {
            mode: ALPHA_MODE_MASK,
            cutoff: 0.5,
            flags,
        },
        AlphaMode::Blend | AlphaMode::Premultiplied | AlphaMode::Add | AlphaMode::Multiply => {
            MaterialAlpha {
                mode: ALPHA_MODE_BLEND,
                cutoff: 0.0,
                flags,
            }
        }
        AlphaMode::Opaque => MaterialAlpha {
            mode: ALPHA_MODE_OPAQUE,
            cutoff: 0.0,
            flags,
        },
    }
}

/// 是否进透明层：blend 族恒透明；opaque 材质保留 factor alpha<1 的兜底。
/// Mask 行恒走不透明 pass（片元端裁切），即使 base_color.a < 1 也不进混合层。
pub fn material_is_transparent(material: &AshMaterial) -> bool {
    match material_alpha_fields(material).mode {
        ALPHA_MODE_BLEND => true,
        ALPHA_MODE_OPAQUE => material.base_color.to_linear().alpha < 1.0,
        _ => false,
    }
}

/// 对象记录的布局镜像：不参与运行时，只用静态断言核对 [`pack_object_record`] 的偏移。
#[repr(C)]
struct ObjectRecordLayout {
    first_index: u32,
    index_count: u32,
    /// `vkCmdDrawIndexed` 的 vertexOffset（字节偏移 ÷ 36，即 `VERTEX_STRIDE`）。
    vertex_base: u32,
    /// 材质环下标（材质槽，跨帧稳定）。
    material_index: u32,
    /// 局部包围盒（转换器逐点扫出；compute 侧推导世界空间包围盒）。
    aabb_min: [f32; 4],
    aabb_max: [f32; 4],
}

const _: () = {
    assert!(std::mem::offset_of!(ObjectRecordLayout, first_index) == 0);
    assert!(std::mem::offset_of!(ObjectRecordLayout, material_index) == 12);
    assert!(std::mem::offset_of!(ObjectRecordLayout, aabb_min) == 16);
    assert!(std::mem::offset_of!(ObjectRecordLayout, aabb_max) == 32);
    assert!(std::mem::size_of::<ObjectRecordLayout>() as u64 == OBJECT_RECORD_SIZE);
};

/// 材质记录布局镜像（标量语义同 Filament：roughness 存 perceptual 值，clamp 与 α=p²
/// 在 shader 做；reflectance 默认 0.5，介电体 F0 = 0.16·reflectance²）。
#[repr(C)]
struct MaterialRecordLayout {
    base_color: [f32; 4],
    metallic: f32,
    perceptual_roughness: f32,
    reflectance: f32,
    tex_emissive: u32,
    tex_base_color: u32,
    tex_normal: u32,
    tex_metallic_roughness: u32,
    tex_occlusion: u32,
    sampler_index: u32,
    alpha_mode: u32,
    alpha_cutoff: f32,
    flags: u32,
    emissive: [f32; 4],
}

const _: () = {
    assert!(std::mem::offset_of!(MaterialRecordLayout, base_color) == 0);
    assert!(std::mem::offset_of!(MaterialRecordLayout, metallic) == 16);
    assert!(std::mem::offset_of!(MaterialRecordLayout, perceptual_roughness) == 20);
    assert!(std::mem::offset_of!(MaterialRecordLayout, reflectance) == 24);
    assert!(std::mem::offset_of!(MaterialRecordLayout, tex_emissive) == 28);
    assert!(std::mem::offset_of!(MaterialRecordLayout, tex_base_color) == 32);
    assert!(std::mem::offset_of!(MaterialRecordLayout, tex_normal) == 36);
    assert!(std::mem::offset_of!(MaterialRecordLayout, tex_metallic_roughness) == 40);
    assert!(std::mem::offset_of!(MaterialRecordLayout, tex_occlusion) == 44);
    assert!(std::mem::offset_of!(MaterialRecordLayout, sampler_index) == 48);
    assert!(std::mem::offset_of!(MaterialRecordLayout, alpha_mode) == 52);
    assert!(std::mem::offset_of!(MaterialRecordLayout, alpha_cutoff) == 56);
    assert!(std::mem::offset_of!(MaterialRecordLayout, flags) == 60);
    assert!(std::mem::offset_of!(MaterialRecordLayout, emissive) == 64);
    assert!(std::mem::size_of::<MaterialRecordLayout>() as u64 == MATERIAL_RECORD_SIZE);
};

/// 对象记录 → 48B 字节（偏移见 [`ObjectRecordLayout`]；aabb 的 w 保持 0）。
#[must_use]
pub fn pack_object_record(
    first_index: u32,
    index_count: u32,
    vertex_base: u32,
    material_index: u32,
    aabb_min: [f32; 3],
    aabb_max: [f32; 3],
) -> [u8; OBJECT_RECORD_SIZE as usize] {
    let mut out = [0u8; OBJECT_RECORD_SIZE as usize];
    put_u32s(
        &mut out,
        0,
        &[first_index, index_count, vertex_base, material_index],
    );
    put_f32s(&mut out, 16, &aabb_min);
    put_f32s(&mut out, 32, &aabb_max);
    out
}

/// 从 48B 字节解码对象记录；长度不足返回 `None`。
#[must_use]
pub fn decode_object_record(bytes: &[u8]) -> Option<ObjectRecordData> {
    if bytes.len() < OBJECT_RECORD_SIZE as usize {
        return None;
    }
    Some(ObjectRecordData {
        first_index: read_u32_le(bytes, 0)?,
        index_count: read_u32_le(bytes, 4)?,
        vertex_base: read_u32_le(bytes, 8)?,
        material_index: read_u32_le(bytes, 12)?,
        aabb_min: [
            read_f32_le(bytes, 16)?,
            read_f32_le(bytes, 20)?,
            read_f32_le(bytes, 24)?,
        ],
        aabb_max: [
            read_f32_le(bytes, 32)?,
            read_f32_le(bytes, 36)?,
            read_f32_le(bytes, 40)?,
        ],
    })
}

/// 材质记录 → 80B 字节（偏移见 [`MaterialRecordLayout`]）。
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "与记录字段逐项对应，便于写侧/对账侧逐参数核对"
)]
pub fn pack_material_record(
    base_color: [f32; 4],
    metallic: f32,
    perceptual_roughness: f32,
    reflectance: f32,
    tex_slots: [u32; 4],
    tex_emissive: u32,
    sampler_index: u32,
    alpha: MaterialAlpha,
    emissive: [f32; 4],
) -> [u8; MATERIAL_RECORD_SIZE as usize] {
    let mut out = [0u8; MATERIAL_RECORD_SIZE as usize];
    put_vec4(&mut out, 0, &base_color);
    put_f32s(&mut out, 16, &[metallic, perceptual_roughness, reflectance]);
    put_u32(&mut out, 28, tex_emissive);
    put_u32s(&mut out, 32, &tex_slots);
    put_u32(&mut out, 48, sampler_index);
    put_u32(&mut out, 52, alpha.mode);
    put_f32s(&mut out, 56, &[alpha.cutoff]);
    put_u32(&mut out, 60, alpha.flags);
    put_f32s(&mut out, 64, &emissive);
    out
}

/// 将 Bevy 材质与当前贴图驻留槽统一编码为 80B GPU 材质记录（帧写入与 `ring_census` 对账唯一口径）。
#[must_use]
pub fn encode_ash_material(
    material: &AshMaterial,
    image_cache: &ImageCache,
) -> [u8; MATERIAL_RECORD_SIZE as usize] {
    let color = material.base_color.to_linear();
    let resident = |texture: Option<&Handle<Image>>| {
        texture.and_then(|handle| image_cache.slots(handle.id()))
    };
    let slots = resident(material.base_color_texture.as_ref())
        .unwrap_or_else(BindlessTextureTable::fallback_slots);
    let optional_slot = |texture: Option<&Handle<Image>>| {
        resident(texture).map_or(NO_TEXTURE_INDEX, |s| s.texture)
    };
    let alpha = material_alpha_fields(material);
    let emissive = material.emissive;
    pack_material_record(
        [color.red, color.green, color.blue, color.alpha],
        material.metallic,
        material.perceptual_roughness,
        material.reflectance,
        [
            slots.texture,
            optional_slot(material.normal_map_texture.as_ref()),
            optional_slot(material.metallic_roughness_texture.as_ref()),
            optional_slot(material.occlusion_texture.as_ref()),
        ],
        optional_slot(material.emissive_texture.as_ref()),
        slots.sampler,
        alpha,
        [emissive.red, emissive.green, emissive.blue, 0.0],
    )
}

/// 从 80B 字节解码材质记录；长度不足返回 `None`。
#[must_use]
pub fn decode_material_record(bytes: &[u8]) -> Option<MaterialRecordData> {
    if bytes.len() < MATERIAL_RECORD_SIZE as usize {
        return None;
    }
    Some(MaterialRecordData {
        base_color: [
            read_f32_le(bytes, 0)?,
            read_f32_le(bytes, 4)?,
            read_f32_le(bytes, 8)?,
            read_f32_le(bytes, 12)?,
        ],
        metallic: read_f32_le(bytes, 16)?,
        perceptual_roughness: read_f32_le(bytes, 20)?,
        reflectance: read_f32_le(bytes, 24)?,
        tex_emissive: read_u32_le(bytes, 28)?,
        tex_slots: [
            read_u32_le(bytes, 32)?,
            read_u32_le(bytes, 36)?,
            read_u32_le(bytes, 40)?,
            read_u32_le(bytes, 44)?,
        ],
        sampler_index: read_u32_le(bytes, 48)?,
        alpha: MaterialAlpha {
            mode: read_u32_le(bytes, 52)?,
            cutoff: read_f32_le(bytes, 56)?,
            flags: read_u32_le(bytes, 60)?,
        },
        emissive: [
            read_f32_le(bytes, 64)?,
            read_f32_le(bytes, 68)?,
            read_f32_le(bytes, 72)?,
            read_f32_le(bytes, 76)?,
        ],
    })
}

/// LOD 变体条目 → 12B 字节（first_index/index_count/vertex_base，与 WGSL `LodEntry` 同序）。
#[must_use]
pub fn pack_lod_entry(
    first_index: u32,
    index_count: u32,
    vertex_base: u32,
) -> [u8; LOD_ENTRY_SIZE as usize] {
    let mut out = [0u8; LOD_ENTRY_SIZE as usize];
    put_u32s(&mut out, 0, &[first_index, index_count, vertex_base]);
    out
}

/// 从 12B 字节解码 LOD 变体条目；长度不足返回 `None`。
#[must_use]
pub fn decode_lod_entry(bytes: &[u8]) -> Option<LodEntryData> {
    if bytes.len() < LOD_ENTRY_SIZE as usize {
        return None;
    }
    Some(LodEntryData {
        first_index: read_u32_le(bytes, 0)?,
        index_count: read_u32_le(bytes, 4)?,
        vertex_base: read_u32_le(bytes, 8)?,
    })
}

/// 模型矩阵 → 64B 模型环字节（列主序）。
#[must_use]
pub fn pack_model(model: &Mat4) -> [u8; MODEL_STRIDE as usize] {
    let mut out = [0u8; MODEL_STRIDE as usize];
    put_mat4(&mut out, 0, model);
    out
}

/// 从 64B 字节解码列主序模型矩阵；长度不足返回 `None`。
#[cfg(test)]
#[must_use]
pub fn decode_model(bytes: &[u8]) -> Option<Mat4> {
    if bytes.len() < MODEL_STRIDE as usize {
        return None;
    }
    let mut cols = [0f32; 16];
    for (i, dst) in cols.iter_mut().enumerate() {
        *dst = read_f32_le(bytes, i * 4)?;
    }
    Some(Mat4::from_cols_array(&cols))
}

/// 从 20B 字节解码 `VkDrawIndexedIndirectCommand`；长度不足返回 `None`。
#[must_use]
pub fn decode_indirect_command(bytes: &[u8]) -> Option<IndirectCommandData> {
    if bytes.len() < INDIRECT_COMMAND_SIZE as usize {
        return None;
    }
    Some(IndirectCommandData {
        index_count: read_u32_le(bytes, 0)?,
        instance_count: read_u32_le(bytes, 4)?,
        first_index: read_u32_le(bytes, 8)?,
        vertex_offset: read_i32_le(bytes, 12)?,
        first_instance: read_u32_le(bytes, 16)?,
    })
}

/// 局部包围盒经 model 变换后的世界空间保守包围盒：8 个角点全部变换后重新取 min/max。
#[must_use]
pub fn conservative_world_aabb(
    model: &Mat4,
    local_min: [f32; 3],
    local_max: [f32; 3],
) -> ([f32; 3], [f32; 3]) {
    use bevy::math::Vec3;
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for &x in &[local_min[0], local_max[0]] {
        for &y in &[local_min[1], local_max[1]] {
            for &z in &[local_min[2], local_max[2]] {
                let p = model.transform_point3(Vec3::new(x, y, z));
                for k in 0..3 {
                    min[k] = min[k].min(p[k]);
                    max[k] = max[k].max(p[k]);
                }
            }
        }
    }
    (min, max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::{Mat4, Vec3};

    #[test]
    fn conservative_transform_bounds_sampled_points() {
        let model = Mat4::from_rotation_y(std::f32::consts::FRAC_PI_6)
            * Mat4::from_scale(Vec3::new(2.0, 0.5, 3.0));
        let (wmin, wmax) = conservative_world_aabb(&model, [-1.0; 3], [1.0; 3]);
        for &x in &[-1.0, 1.0] {
            for &y in &[-1.0, 1.0] {
                for &z in &[-1.0, 1.0] {
                    let p = model.transform_point3(Vec3::new(x, y, z));
                    for k in 0..3 {
                        assert!(p[k] >= wmin[k] - 1e-5 && p[k] <= wmax[k] + 1e-5);
                    }
                }
            }
        }
    }

    #[test]
    fn identity_transform_is_exact() {
        let (wmin, wmax) =
            conservative_world_aabb(&Mat4::IDENTITY, [-1.0, 0.0, -2.0], [1.0, 3.0, 2.0]);
        assert_eq!(wmin, [-1.0, 0.0, -2.0]);
        assert_eq!(wmax, [1.0, 3.0, 2.0]);
    }

    #[test]
    fn pack_and_decode_object_record_roundtrip() {
        let bytes = pack_object_record(7, 99, 11, 3, [-1.5, 0.0, 2.5], [3.0, 4.0, 5.0]);
        assert_eq!(bytes.len(), OBJECT_RECORD_SIZE as usize);
        assert_eq!(read_f32_le(&bytes, 28), Some(0.0));
        let decoded = decode_object_record(&bytes).unwrap();
        assert_eq!(
            decoded,
            ObjectRecordData {
                first_index: 7,
                index_count: 99,
                vertex_base: 11,
                material_index: 3,
                aabb_min: [-1.5, 0.0, 2.5],
                aabb_max: [3.0, 4.0, 5.0],
            }
        );
        assert!(decode_object_record(&bytes[..47]).is_none());
    }

    #[test]
    fn pack_and_decode_model_roundtrip() {
        let m = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0))
            * Mat4::from_rotation_y(0.42);
        let bytes = pack_model(&m);
        assert_eq!(bytes.len(), 64);
        assert_eq!(decode_model(&bytes), Some(m));
        assert!(decode_model(&bytes[..63]).is_none());
    }

    #[test]
    fn pack_and_decode_material_record_roundtrip() {
        let alpha = MaterialAlpha {
            mode: ALPHA_MODE_MASK,
            cutoff: 0.5,
            flags: MATERIAL_FLAG_DOUBLE_SIDED,
        };
        let bytes = pack_material_record(
            [0.1, 0.2, 0.3, 1.0],
            0.75,
            0.5,
            0.5,
            [7, u32::MAX, 9, u32::MAX],
            5,
            3,
            alpha,
            [0.25, 0.5, 0.75, 0.0],
        );
        assert_eq!(bytes.len(), MATERIAL_RECORD_SIZE as usize);
        let decoded = decode_material_record(&bytes).unwrap();
        assert_eq!(
            decoded,
            MaterialRecordData {
                base_color: [0.1, 0.2, 0.3, 1.0],
                metallic: 0.75,
                perceptual_roughness: 0.5,
                reflectance: 0.5,
                tex_emissive: 5,
                tex_slots: [7, u32::MAX, 9, u32::MAX],
                sampler_index: 3,
                alpha,
                emissive: [0.25, 0.5, 0.75, 0.0],
            }
        );
        assert!(decode_material_record(&bytes[..79]).is_none());
    }

    #[test]
    fn pack_and_decode_lod_entry_and_indirect_roundtrip() {
        let bytes = pack_lod_entry(7, 99, 11);
        assert_eq!(
            decode_lod_entry(&bytes),
            Some(LodEntryData {
                first_index: 7,
                index_count: 99,
                vertex_base: 11,
            })
        );
        assert!(decode_lod_entry(&bytes[..11]).is_none());

        let mut cmd = [0u8; 20];
        put_u32s(&mut cmd, 0, &[36, 1, 12, (-4i32).cast_unsigned(), 5]);
        assert_eq!(
            decode_indirect_command(&cmd),
            Some(IndirectCommandData {
                index_count: 36,
                instance_count: 1,
                first_index: 12,
                vertex_offset: -4,
                first_instance: 5,
            })
        );
        assert!(decode_indirect_command(&cmd[..19]).is_none());
    }
}
