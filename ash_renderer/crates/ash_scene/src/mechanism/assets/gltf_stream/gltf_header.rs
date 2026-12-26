//! 轻量 glTF / glb 头部解析：只读 `.gltf` JSON 或 `.glb` Chunk 0 JSON，绝不整文件读入
//! 数百 MB 的二进制块，记录外部 `.bin` 或 Chunk 1 BIN 的文件偏移供后台线程按需 `seek`。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use bevy::gltf::gltf;

use ash_common::bytes::read_u32_le;

/// `.glb` 二进制封装魔数与 Chunk 类型常量（glTF 2.0 规范）。
const GLB_MAGIC: u32 = 0x4654_6C67; // "glTF"
const GLB_VERSION: u32 = 2;
const CHUNK_TYPE_JSON: u32 = 0x4E4F_534A; // "JSON"
const CHUNK_TYPE_BIN: u32 = 0x004E_4942; // "BIN\0"

/// 流式器支持的 `extensionsRequired` 白名单（其余未覆盖必选扩展自动回退原 `GltfLoader`）。
const SUPPORTED_REQUIRED_EXTENSIONS: &[&str] = &[
    "KHR_texture_transform",
    "KHR_materials_emissive_strength",
    "KHR_materials_unlit",
    "KHR_materials_specular",
    "KHR_materials_ior",
];

/// 解析后的单个 glTF buffer 的磁盘随机读取源。
#[derive(Clone, Debug)]
pub(super) struct BufferSource {
    pub path: PathBuf,
    /// buffer 0 字节在目标文件中的起始绝对偏移（外部 `.bin` 为 0，`.glb` 为 Chunk 1 payload 偏移）。
    pub base_offset: u64,
    pub byte_len: u64,
}

/// 头部读取产物：只含轻量 JSON 文档与各 buffer 的磁盘切片定位。
pub(super) struct ParsedGltfHeader {
    pub document: gltf::Document,
    pub buffers: Vec<BufferSource>,
    pub base_dir: PathBuf,
}

/// 无法走流式快路径的原因（分为“特性不适用需自动回退”与“读取/解析错误”两类）。
#[derive(Debug)]
pub(super) enum HeaderReject {
    /// 资产含骨骼蒙皮/变形目标/未覆盖必选扩展等，自动回退原 `GltfLoader` 整包链路。
    UnsupportedFallback(String),
    /// 文件缺失或格式损坏，同样可回退原链路让标准失败通道报错。
    IoOrParse(String),
}

impl HeaderReject {
    pub(super) fn reason(&self) -> &str {
        match self {
            Self::UnsupportedFallback(s) | Self::IoOrParse(s) => s,
        }
    }
}

/// 仅读取 `.gltf` JSON 或 `.glb` Chunk 0 JSON 并校验流式兼容性。
pub(super) fn parse_header_only(file_path: &Path) -> Result<ParsedGltfHeader, HeaderReject> {
    let base_dir = file_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let is_glb = file_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("glb"));

    let (json_bytes, glb_bin_slice) = if is_glb {
        read_glb_json_chunk(file_path)?
    } else {
        let bytes = std::fs::read(file_path)
            .map_err(|e| HeaderReject::IoOrParse(format!("读取 {} 失败: {e}", file_path.display())))?;
        (bytes, None)
    };

    let root = gltf::json::Root::from_slice(&json_bytes)
        .map_err(|e| HeaderReject::IoOrParse(format!("JSON 解析失败: {e}")))?;
    // 校验 JSON 内全部数组下标与引用合法性（纯内存校验，不读取 BIN），防畸形 glTF 越界 panic。
    let document = gltf::Document::from_json(root)
        .map_err(|e| HeaderReject::IoOrParse(format!("glTF JSON 结构校验失败: {e}")))?;

    check_compatibility(&document)?;
    let buffers = resolve_buffers(&document, file_path, &base_dir, glb_bin_slice)?;

    Ok(ParsedGltfHeader {
        document,
        buffers,
        base_dir,
    })
}

/// GLB 头部解析返回：Chunk 0 JSON 字节 + 可选 Chunk 1 BIN 的 `(起始偏移, 长度)`。
type GlbJsonAndBin = (Vec<u8>, Option<(u64, u64)>);

/// 只读 `.glb` 前 12 B 文件头 + Chunk 0 JSON + Chunk 1 头部（8 B），跳过数百 MB Chunk 1 正文。
fn read_glb_json_chunk(file_path: &Path) -> Result<GlbJsonAndBin, HeaderReject> {
    let mut file = File::open(file_path)
        .map_err(|e| HeaderReject::IoOrParse(format!("打开 {} 失败: {e}", file_path.display())))?;
    let file_len = file
        .metadata()
        .map_err(|e| HeaderReject::IoOrParse(format!("读取文件元数据失败: {e}")))?
        .len();
    if file_len < 20 {
        return Err(HeaderReject::IoOrParse("GLB 文件过短（不足 20B）".into()));
    }
    let mut hdr = [0u8; 20];
    file.read_exact(&mut hdr)
        .map_err(|e| HeaderReject::IoOrParse(format!("读取 GLB 头失败: {e}")))?;
    let magic = read_u32_le(&hdr, 0).unwrap_or(0);
    let version = read_u32_le(&hdr, 4).unwrap_or(0);
    let declared_len = read_u32_le(&hdr, 8).unwrap_or(0) as u64;
    let json_len = read_u32_le(&hdr, 12).unwrap_or(0) as u64;
    let json_type = read_u32_le(&hdr, 16).unwrap_or(0);
    if magic != GLB_MAGIC || version != GLB_VERSION {
        return Err(HeaderReject::IoOrParse(format!(
            "非法的 GLB 魔数或版本: magic={magic:#x}, version={version}"
        )));
    }
    if json_type != CHUNK_TYPE_JSON {
        return Err(HeaderReject::IoOrParse("GLB Chunk 0 不是 JSON".into()));
    }
    if 20 + json_len > file_len || declared_len > file_len {
        return Err(HeaderReject::IoOrParse("GLB Chunk 0 长度越界".into()));
    }
    let mut json_bytes = vec![0u8; json_len as usize];
    file.read_exact(&mut json_bytes)
        .map_err(|e| HeaderReject::IoOrParse(format!("读取 GLB Chunk 0 失败: {e}")))?;

    // 探测 Chunk 1（BIN）偏移与长度，不读取其内容
    let bin_hdr_pos = 20 + json_len;
    let bin_slice = if bin_hdr_pos + 8 <= file_len {
        file.seek(SeekFrom::Start(bin_hdr_pos))
            .map_err(|e| HeaderReject::IoOrParse(format!("定位 GLB Chunk 1 失败: {e}")))?;
        let mut ch = [0u8; 8];
        file.read_exact(&mut ch)
            .map_err(|e| HeaderReject::IoOrParse(format!("读取 GLB Chunk 1 头失败: {e}")))?;
        let bin_len = read_u32_le(&ch, 0).unwrap_or(0) as u64;
        let bin_type = read_u32_le(&ch, 4).unwrap_or(0);
        if bin_type == CHUNK_TYPE_BIN && bin_hdr_pos + 8 + bin_len <= file_len {
            Some((bin_hdr_pos + 8, bin_len))
        } else {
            None
        }
    } else {
        None
    };
    Ok((json_bytes, bin_slice))
}

/// 静态场景兼容性预检：不支持的特性自动回退原 `GltfLoader`，不静默丢内容。
fn check_compatibility(doc: &gltf::Document) -> Result<(), HeaderReject> {
    if doc.skins().next().is_some() {
        return Err(HeaderReject::UnsupportedFallback(
            "包含骨骼蒙皮（skins），回退原整包加载器".into(),
        ));
    }
    for ext in doc.extensions_required() {
        if !SUPPORTED_REQUIRED_EXTENSIONS.contains(&ext) {
            return Err(HeaderReject::UnsupportedFallback(format!(
                "包含未覆盖必选扩展 {ext}，回退原整包加载器"
            )));
        }
    }
    for mesh in doc.meshes() {
        for prim in mesh.primitives() {
            if prim.mode() != gltf::mesh::Mode::Triangles {
                return Err(HeaderReject::UnsupportedFallback(format!(
                    "包含非三角形拓扑 {:?}，回退原整包加载器",
                    prim.mode()
                )));
            }
            if prim.morph_targets().next().is_some() {
                return Err(HeaderReject::UnsupportedFallback(
                    "包含变形目标（morph targets），回退原整包加载器".into(),
                ));
            }
        }
    }
    for acc in doc.accessors() {
        if acc.sparse().is_some() {
            return Err(HeaderReject::UnsupportedFallback(
                "包含稀疏 accessor，回退原整包加载器".into(),
            ));
        }
    }
    if doc.scenes().next().is_none() {
        return Err(HeaderReject::UnsupportedFallback(
            "资产不含场景节点定义，回退原整包加载器".into(),
        ));
    }
    Ok(())
}

/// 解析每个 glTF buffer 对应的磁盘文件与起始偏移（拒绝内联 base64 data URI）。
fn resolve_buffers(
    doc: &gltf::Document,
    glb_path: &Path,
    base_dir: &Path,
    glb_bin_slice: Option<(u64, u64)>,
) -> Result<Vec<BufferSource>, HeaderReject> {
    let mut out = Vec::with_capacity(doc.buffers().len());
    for buf in doc.buffers() {
        match buf.source() {
            gltf::buffer::Source::Bin => {
                let (base_offset, byte_len) = glb_bin_slice.ok_or_else(|| {
                    HeaderReject::IoOrParse("GLB 引用内置 BIN 但缺少 Chunk 1".into())
                })?;
                out.push(BufferSource {
                    path: glb_path.to_path_buf(),
                    base_offset,
                    byte_len,
                });
            }
            gltf::buffer::Source::Uri(uri) => {
                if uri.starts_with("data:") {
                    return Err(HeaderReject::UnsupportedFallback(
                        "包含内联 data URI buffer，回退原整包加载器".into(),
                    ));
                }
                let decoded = percent_decode_uri(uri);
                let path = base_dir.join(decoded);
                let byte_len = std::fs::metadata(&path)
                    .map_err(|e| {
                        HeaderReject::IoOrParse(format!(
                            "找不到外部 buffer {}: {e}",
                            path.display()
                        ))
                    })?
                    .len();
                out.push(BufferSource {
                    path,
                    base_offset: 0,
                    byte_len,
                });
            }
        }
    }
    Ok(out)
}

/// 解码 URI 中的 `%XX` 字节（处理带空格或特殊字符的外链文件名）。
pub(super) fn percent_decode_uri(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decode_handles_spaces_and_plain_names() {
        assert_eq!(percent_decode_uri("my%20file%2B1.bin"), "my file+1.bin");
        assert_eq!(percent_decode_uri("Sponza.bin"), "Sponza.bin");
    }

    #[test]
    fn parses_real_sponza_header_only_quickly() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../assets/scenes/indoor/sponza/glTF/Sponza.gltf");
        if !path.exists() {
            return;
        }
        let parsed = parse_header_only(&path).expect("Sponza.gltf 应通过流式头部解析");
        assert_eq!(parsed.document.meshes().len(), 1);
        assert_eq!(parsed.document.materials().len(), 25);
        assert_eq!(parsed.buffers.len(), 1);
    }

    #[test]
    fn parses_real_zero_day_glb_header_without_reading_bin() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../assets/scenes/indoor/zero_day/zero_day_measure_one.glb");
        if !path.exists() {
            return;
        }
        let started = std::time::Instant::now();
        let parsed = parse_header_only(&path).expect("500 MB zero_day.glb 应秒过流式头部解析");
        let elapsed_ms = started.elapsed().as_secs_f32() * 1000.0;
        assert_eq!(parsed.document.meshes().len(), 7159);
        assert_eq!(parsed.buffers.len(), 1);
        assert!(parsed.buffers[0].base_offset > 20);
        // 纯读 Chunk 0 JSON 不应出现秒级整包卡顿（debug 模式下给足 1500ms 宽限，release < 80ms）
        assert!(elapsed_ms < 1500.0, "仅读 JSON 头不应耗时 {elapsed_ms:.1} ms");
    }
}
