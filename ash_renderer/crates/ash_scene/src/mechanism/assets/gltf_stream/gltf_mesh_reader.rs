//! 按精确文件偏移随机 `seek` 读取单个 glTF primitive 并构建 `bevy::mesh::Mesh`。
//!
//! 后台工作线程每条各自持有只读 `File` 句柄缓存，多线程并发读取同一 500 MB `.glb`
//! 或 `.bin` 的不同偏移区间时互不争锁、无需把整块二进制读进内存。

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

use bevy::{
    asset::RenderAssetUsages,
    gltf::gltf,
    mesh::{Indices, Mesh, PrimitiveTopology},
};

use ash_common::bytes::{read_f32_le, read_u16_le, read_u32_le};

use super::gltf_header::BufferSource;

/// 组件数据类型（与 glTF 2.0 accessor `componentType` 一一对应）。
#[derive(Clone, Copy, Debug)]
pub(super) enum ComponentKind {
    I8,
    U8,
    I16,
    U16,
    U32,
    F32,
}

impl ComponentKind {
    fn from_gltf(dt: gltf::accessor::DataType) -> Self {
        match dt {
            gltf::accessor::DataType::I8 => Self::I8,
            gltf::accessor::DataType::U8 => Self::U8,
            gltf::accessor::DataType::I16 => Self::I16,
            gltf::accessor::DataType::U16 => Self::U16,
            gltf::accessor::DataType::U32 => Self::U32,
            gltf::accessor::DataType::F32 => Self::F32,
        }
    }

    fn byte_size(self) -> usize {
        match self {
            Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::U32 | Self::F32 => 4,
        }
    }
}

/// 单个顶点属性或索引 accessor 的纯 POD 磁盘定位描述（可安全跨线程发送）。
#[derive(Clone, Debug)]
pub(super) struct AccessorSlice {
    pub path: PathBuf,
    pub file_offset: u64,
    pub byte_len: usize,
    pub byte_stride: usize,
    pub count: usize,
    pub component: ComponentKind,
    pub components_per_elem: usize,
    pub normalized: bool,
}

/// 单个 primitive 的全部几何读取任务描述。
#[derive(Clone, Debug)]
pub(super) struct PrimitiveTask {
    pub positions: AccessorSlice,
    pub normals: Option<AccessorSlice>,
    pub uvs: Option<AccessorSlice>,
    pub colors: Option<AccessorSlice>,
    pub indices: Option<AccessorSlice>,
}

impl AccessorSlice {
    /// 从 glTF `Accessor` 抽出磁盘精确区间与步长，提前做越界校验。
    pub(super) fn from_accessor(
        acc: &gltf::Accessor<'_>,
        buffers: &[BufferSource],
    ) -> Result<Self, String> {
        let view = acc
            .view()
            .ok_or_else(|| format!("accessor #{} 缺少 bufferView", acc.index()))?;
        let buf_idx = view.buffer().index();
        let src = buffers
            .get(buf_idx)
            .ok_or_else(|| format!("buffer #{buf_idx} 越界"))?;
        let component = ComponentKind::from_gltf(acc.data_type());
        let components_per_elem = acc.dimensions().multiplicity();
        let elem_size = component.byte_size() * components_per_elem;
        let byte_stride = view.stride().unwrap_or(elem_size);
        if byte_stride < elem_size {
            return Err(format!(
                "accessor #{} byteStride({byte_stride}) < 元素长度({elem_size})",
                acc.index()
            ));
        }
        let count = acc.count();
        let byte_len = if count == 0 {
            0
        } else {
            (count - 1)
                .checked_mul(byte_stride)
                .and_then(|v| v.checked_add(elem_size))
                .ok_or_else(|| format!("accessor #{} 字节长度溢出", acc.index()))?
        };
        let rel_offset = (view.offset() as u64)
            .checked_add(acc.offset() as u64)
            .ok_or_else(|| format!("accessor #{} 偏移溢出", acc.index()))?;
        if rel_offset + byte_len as u64 > src.byte_len {
            return Err(format!(
                "accessor #{} 区间 {}..{} 越出 buffer 总长 {}",
                acc.index(),
                rel_offset,
                rel_offset + byte_len as u64,
                src.byte_len
            ));
        }
        Ok(Self {
            path: src.path.clone(),
            file_offset: src.base_offset + rel_offset,
            byte_len,
            byte_stride,
            count,
            component,
            components_per_elem,
            normalized: acc.normalized(),
        })
    }
}

/// 从一个 glTF primitive 抽出背景线程所需的全部读取切片。
pub(super) fn extract_primitive_task(
    prim: &gltf::Primitive<'_>,
    buffers: &[BufferSource],
) -> Result<PrimitiveTask, String> {
    let pos_acc = prim
        .get(&gltf::Semantic::Positions)
        .ok_or_else(|| "primitive 缺少 POSITION 属性".to_string())?;
    let positions = AccessorSlice::from_accessor(&pos_acc, buffers)?;
    let normals = prim
        .get(&gltf::Semantic::Normals)
        .map(|a| AccessorSlice::from_accessor(&a, buffers))
        .transpose()?;
    let uvs = prim
        .get(&gltf::Semantic::TexCoords(0))
        .map(|a| AccessorSlice::from_accessor(&a, buffers))
        .transpose()?;
    let colors = prim
        .get(&gltf::Semantic::Colors(0))
        .map(|a| AccessorSlice::from_accessor(&a, buffers))
        .transpose()?;
    let indices = prim
        .indices()
        .map(|a| AccessorSlice::from_accessor(&a, buffers))
        .transpose()?;
    Ok(PrimitiveTask {
        positions,
        normals,
        uvs,
        colors,
        indices,
    })
}

/// 在后台线程上按偏移随机读取并组装一份 `bevy::mesh::Mesh`（含属性长度与索引越界前置校验）。
pub(super) fn read_primitive_mesh(
    task: &PrimitiveTask,
    files: &mut HashMap<PathBuf, File>,
) -> Result<Mesh, String> {
    let pos_bytes = read_slice(&task.positions, files)?;
    let positions = decode_vec3_f32(&task.positions, &pos_bytes)?;
    let vertex_count = positions.len();
    if vertex_count == 0 {
        return Err("primitive 顶点数为 0".to_string());
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);

    let has_normals = if let Some(norm_slice) = &task.normals {
        let bytes = read_slice(norm_slice, files)?;
        let normals = decode_vec3_f32(norm_slice, &bytes)?;
        if normals.len() != vertex_count {
            return Err(format!(
                "NORMAL 数量({}) 与 POSITION({}) 不一致",
                normals.len(),
                vertex_count
            ));
        }
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
        true
    } else {
        false
    };

    if let Some(uv_slice) = &task.uvs {
        let bytes = read_slice(uv_slice, files)?;
        let uvs = decode_vec2_f32(uv_slice, &bytes)?;
        if uvs.len() != vertex_count {
            return Err(format!(
                "UV_0 数量({}) 与 POSITION({}) 不一致",
                uvs.len(),
                vertex_count
            ));
        }
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    }

    if let Some(color_slice) = &task.colors {
        let bytes = read_slice(color_slice, files)?;
        let colors = decode_color_f32x4(color_slice, &bytes)?;
        if colors.len() != vertex_count {
            return Err(format!(
                "COLOR_0 数量({}) 与 POSITION({}) 不一致",
                colors.len(),
                vertex_count
            ));
        }
        mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    }

    if let Some(idx_slice) = &task.indices {
        let bytes = read_slice(idx_slice, files)?;
        let indices = decode_indices(idx_slice, &bytes)?;
        // 后台补算法线前必须校验索引范围，防止畸形 glTF 触发后台工作线程越界 panic。
        if let Some(bad) = indices.iter().find(|&idx| idx >= vertex_count) {
            return Err(format!(
                "索引值 {bad} 越界（顶点数 {vertex_count}）"
            ));
        }
        if !has_normals && !indices.len().is_multiple_of(3) {
            return Err(format!(
                "缺法线的索引网格顶点数({}) 不是 3 的倍数",
                indices.len()
            ));
        }
        mesh.insert_indices(indices);
    }

    // 源模型缺法线时自动补算（有索引算平滑法线，无索引校验 3 倍数后算面法线）。
    if !has_normals {
        if mesh.indices().is_some() {
            mesh.compute_smooth_normals();
        } else {
            if !vertex_count.is_multiple_of(3) {
                return Err(format!(
                    "缺法线的非索引网格顶点数({vertex_count}) 不是 3 的倍数"
                ));
            }
            mesh.compute_flat_normals();
        }
    }
    Ok(mesh)
}

/// 复用线程局部 `File` 句柄，直接 `seek` 读取目标字节切片。
pub(super) fn read_file_range(
    path: &PathBuf,
    offset: u64,
    len: usize,
    files: &mut HashMap<PathBuf, File>,
) -> Result<Vec<u8>, String> {
    if len == 0 {
        return Ok(Vec::new());
    }
    let file = match files.entry(path.clone()) {
        std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
        std::collections::hash_map::Entry::Vacant(e) => {
            let f = File::open(path)
                .map_err(|err| format!("打开 {} 失败: {err}", path.display()))?;
            e.insert(f)
        }
    };
    file.seek(SeekFrom::Start(offset))
        .map_err(|err| format!("seek {} @ {offset} 失败: {err}", path.display()))?;
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf)
        .map_err(|err| format!("读取 {} @ {offset}+{len} 失败: {err}", path.display()))?;
    Ok(buf)
}

fn read_slice(
    slice: &AccessorSlice,
    files: &mut HashMap<PathBuf, File>,
) -> Result<Vec<u8>, String> {
    read_file_range(&slice.path, slice.file_offset, slice.byte_len, files)
}

fn decode_vec3_f32(slice: &AccessorSlice, bytes: &[u8]) -> Result<Vec<[f32; 3]>, String> {
    if !matches!(slice.component, ComponentKind::F32) || slice.components_per_elem != 3 {
        return Err(format!(
            "VEC3 属性格式不支持: {:?} × {}",
            slice.component, slice.components_per_elem
        ));
    }
    let mut out = Vec::with_capacity(slice.count);
    for i in 0..slice.count {
        let base = i * slice.byte_stride;
        let x = read_f32_le(bytes, base).ok_or_else(|| "VEC3 X 越界".to_string())?;
        let y = read_f32_le(bytes, base + 4).ok_or_else(|| "VEC3 Y 越界".to_string())?;
        let z = read_f32_le(bytes, base + 8).ok_or_else(|| "VEC3 Z 越界".to_string())?;
        out.push([x, y, z]);
    }
    Ok(out)
}

fn decode_vec2_f32(slice: &AccessorSlice, bytes: &[u8]) -> Result<Vec<[f32; 2]>, String> {
    if slice.components_per_elem != 2 {
        return Err(format!("UV 属性维数不支持: {}", slice.components_per_elem));
    }
    let mut out = Vec::with_capacity(slice.count);
    for i in 0..slice.count {
        let base = i * slice.byte_stride;
        let (u, v) = match slice.component {
            ComponentKind::F32 => (
                read_f32_le(bytes, base).ok_or_else(|| "UV U 越界".to_string())?,
                read_f32_le(bytes, base + 4).ok_or_else(|| "UV V 越界".to_string())?,
            ),
            ComponentKind::U8 => {
                let u = *bytes.get(base).ok_or_else(|| "UV U8 越界".to_string())?;
                let v = *bytes.get(base + 1).ok_or_else(|| "UV U8 越界".to_string())?;
                if slice.normalized {
                    (f32::from(u) / 255.0, f32::from(v) / 255.0)
                } else {
                    (f32::from(u), f32::from(v))
                }
            }
            ComponentKind::U16 => {
                let u = read_u16_le(bytes, base).ok_or_else(|| "UV U16 越界".to_string())?;
                let v = read_u16_le(bytes, base + 2).ok_or_else(|| "UV U16 越界".to_string())?;
                if slice.normalized {
                    (f32::from(u) / 65535.0, f32::from(v) / 65535.0)
                } else {
                    (f32::from(u), f32::from(v))
                }
            }
            other => return Err(format!("UV 组件类型不支持: {other:?}")),
        };
        out.push([u, v]);
    }
    Ok(out)
}

fn decode_color_f32x4(slice: &AccessorSlice, bytes: &[u8]) -> Result<Vec<[f32; 4]>, String> {
    if slice.components_per_elem != 3 && slice.components_per_elem != 4 {
        return Err(format!(
            "COLOR_0 属性维数不支持: {}",
            slice.components_per_elem
        ));
    }
    let has_alpha = slice.components_per_elem == 4;
    let mut out = Vec::with_capacity(slice.count);
    for i in 0..slice.count {
        let base = i * slice.byte_stride;
        let rgba = match slice.component {
            ComponentKind::F32 => [
                read_f32_le(bytes, base).ok_or_else(|| "COLOR R 越界".to_string())?,
                read_f32_le(bytes, base + 4).ok_or_else(|| "COLOR G 越界".to_string())?,
                read_f32_le(bytes, base + 8).ok_or_else(|| "COLOR B 越界".to_string())?,
                if has_alpha {
                    read_f32_le(bytes, base + 12).ok_or_else(|| "COLOR A 越界".to_string())?
                } else {
                    1.0
                },
            ],
            ComponentKind::U8 => [
                f32::from(*bytes.get(base).ok_or_else(|| "COLOR U8 越界".to_string())?) / 255.0,
                f32::from(*bytes.get(base + 1).ok_or_else(|| "COLOR U8 越界".to_string())?) / 255.0,
                f32::from(*bytes.get(base + 2).ok_or_else(|| "COLOR U8 越界".to_string())?) / 255.0,
                if has_alpha {
                    f32::from(*bytes.get(base + 3).ok_or_else(|| "COLOR U8 越界".to_string())?)
                        / 255.0
                } else {
                    1.0
                },
            ],
            ComponentKind::U16 => [
                f32::from(read_u16_le(bytes, base).ok_or_else(|| "COLOR U16 越界".to_string())?)
                    / 65535.0,
                f32::from(
                    read_u16_le(bytes, base + 2).ok_or_else(|| "COLOR U16 越界".to_string())?,
                ) / 65535.0,
                f32::from(
                    read_u16_le(bytes, base + 4).ok_or_else(|| "COLOR U16 越界".to_string())?,
                ) / 65535.0,
                if has_alpha {
                    f32::from(
                        read_u16_le(bytes, base + 6).ok_or_else(|| "COLOR U16 越界".to_string())?,
                    ) / 65535.0
                } else {
                    1.0
                },
            ],
            other => return Err(format!("COLOR_0 组件类型不支持: {other:?}")),
        };
        out.push(rgba);
    }
    Ok(out)
}

fn decode_indices(slice: &AccessorSlice, bytes: &[u8]) -> Result<Indices, String> {
    match slice.component {
        ComponentKind::U8 => {
            let mut out = Vec::with_capacity(slice.count);
            for i in 0..slice.count {
                let v = *bytes
                    .get(i * slice.byte_stride)
                    .ok_or_else(|| "索引 U8 越界".to_string())?;
                out.push(u16::from(v));
            }
            Ok(Indices::U16(out))
        }
        ComponentKind::U16 => {
            let mut out = Vec::with_capacity(slice.count);
            for i in 0..slice.count {
                let v = read_u16_le(bytes, i * slice.byte_stride)
                    .ok_or_else(|| "索引 U16 越界".to_string())?;
                out.push(v);
            }
            Ok(Indices::U16(out))
        }
        ComponentKind::U32 => {
            let mut out = Vec::with_capacity(slice.count);
            for i in 0..slice.count {
                let v = read_u32_le(bytes, i * slice.byte_stride)
                    .ok_or_else(|| "索引 U32 越界".to_string())?;
                out.push(v);
            }
            Ok(Indices::U32(out))
        }
        other => Err(format!("索引组件类型不支持: {other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mechanism::assets::gltf_stream::gltf_header::parse_header_only;
    use std::path::Path;

    #[test]
    fn reads_single_sponza_primitive_by_seek() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../assets/scenes/indoor/sponza/glTF/Sponza.gltf");
        if !path.exists() {
            return;
        }
        let parsed = parse_header_only(&path).unwrap();
        let prim = parsed
            .document
            .meshes()
            .next()
            .unwrap()
            .primitives()
            .next()
            .unwrap();
        let task = extract_primitive_task(&prim, &parsed.buffers).unwrap();
        let mut files = HashMap::new();
        let mesh = read_primitive_mesh(&task, &mut files).unwrap();
        assert!(mesh.count_vertices() > 0);
        assert!(mesh.indices().is_some());
        assert!(ash_render_core::convert_mesh(&mesh).is_ok());
    }
}
