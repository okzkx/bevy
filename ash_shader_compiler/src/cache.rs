//! 着色器本地内容哈希磁盘缓存与多核并行目录加载器。
//!
//! 缓存键覆盖「格式版本 + naga 版本 + 全量 `HOST_LAYOUT_GATE` 指纹 + `spirv-val` 开关 +
//! 入口 `stem` + 展开公共片段后的完整 WGSL 源码」，按 `<stem>.ashspv` 原子落盘覆写（不堆积旧文件），
//! 任何损坏、截断或版本漂移均静默退回重编并覆盖刷新。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use crate::abi::{
    ReflectedEntry, ReflectedResource, ReflectedShader, ShaderArrayShape, ShaderDescKind,
    ShaderStageKind,
};
use crate::error::ShaderCompileError;
use crate::host_layout::{check_all_gates_hit, HOST_LAYOUT_GATE};
use crate::imports::{discover_shader_entries, expand_imports};
use crate::sha256::{sha256_bytes, Sha256, DIGEST_LEN};
use crate::spirv::{compile_wgsl, CompiledShader, PatchOutcome};

const CACHE_MAGIC: &[u8; 8] = b"ASHSPV01";
const CACHE_SCHEMA_TAG: &str = "ash_shader_cache_v1|naga=30.0.1|adjust_coord=1";
const HEADER_LEN: usize = 8 + DIGEST_LEN + DIGEST_LEN;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 单个入口从外部目录加载（缓存命中或现编）后的完整结果。
#[derive(Clone, Debug)]
pub struct LoadedShader {
    pub stem: String,
    pub path: PathBuf,
    pub imports: Vec<String>,
    pub compiled: CompiledShader,
    pub cache_hit: bool,
    pub gate_hits: Vec<bool>,
}

/// 目录加载统计（供启动日志与 BRP/界面展示冷热缓存效果）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LoadDirStats {
    pub total: usize,
    pub cache_hits: usize,
    pub compiled_count: usize,
    pub elapsed_ms: f64,
}

/// 全目录着色器加载结果（已按路径排序并完成全量跨端布局守卫覆盖核对）。
#[derive(Clone, Debug)]
pub struct LoadedShaderDir {
    pub shaders: Vec<LoadedShader>,
    pub stats: LoadDirStats,
}

/// 计算单入口着色器的内容哈希键（覆盖展开后完整源码、跨端布局守卫全表与校验模式）。
#[must_use]
pub fn compute_cache_key(
    stem: &str,
    expanded_source: &str,
    spirv_val_enabled: bool,
) -> [u8; DIGEST_LEN] {
    let mut h = Sha256::new();
    h.update_str(CACHE_SCHEMA_TAG);
    h.update_str(env!("CARGO_PKG_VERSION"));
    h.update(&[u8::from(spirv_val_enabled)]);
    h.update_u32(HOST_LAYOUT_GATE.len() as u32);
    for gate in HOST_LAYOUT_GATE {
        match gate.stem {
            Some(s) => {
                h.update(&[1]);
                h.update_str(s);
            }
            None => h.update(&[0]),
        }
        h.update_str(gate.name);
        h.update_u32(gate.wgsl_span);
        h.update_u32(gate.host_size);
        h.update_u32(gate.fields.len() as u32);
        for &(field_name, offset) in gate.fields {
            h.update_str(field_name);
            h.update_u32(offset);
        }
    }
    h.update_str(stem);
    h.update_str(expanded_source);
    h.finalize()
}

/// 缓存文件路径：每个入口固定 `<cache_dir>/<stem>.ashspv`，变更时原子覆盖，不堆积历史废档。
#[must_use]
pub fn cache_file_path(cache_dir: &Path, stem: &str) -> PathBuf {
    cache_dir.join(format!("{stem}.ashspv"))
}

/// 加载单个入口：先展开 `#import` 算内容哈希，命中本地缓存直接读回，未命中则编译并写回缓存。
pub fn load_or_compile_entry(
    entry_path: &Path,
    common_dir: &Path,
    stem: &str,
    cache_dir: Option<&Path>,
    val_exe: Option<&Path>,
) -> Result<LoadedShader, ShaderCompileError> {
    load_entry_inner(entry_path, common_dir, stem, cache_dir, val_exe, true)
}

/// 强制现编单个入口（跳过读缓存，但编译通过后会刷新磁盘缓存），供手动全量重载使用。
pub fn compile_entry_and_cache(
    entry_path: &Path,
    common_dir: &Path,
    stem: &str,
    cache_dir: Option<&Path>,
    val_exe: Option<&Path>,
) -> Result<LoadedShader, ShaderCompileError> {
    load_entry_inner(entry_path, common_dir, stem, cache_dir, val_exe, false)
}

fn load_entry_inner(
    entry_path: &Path,
    common_dir: &Path,
    stem: &str,
    cache_dir: Option<&Path>,
    val_exe: Option<&Path>,
    allow_cache_read: bool,
) -> Result<LoadedShader, ShaderCompileError> {
    let expanded = expand_imports(entry_path, common_dir)?;
    let key = compute_cache_key(stem, &expanded.source, val_exe.is_some());

    if allow_cache_read
        && let Some(dir) = cache_dir
        && let Some((compiled, gate_hits)) = read_cache_file(&cache_file_path(dir, stem), &key, stem)
    {
        return Ok(LoadedShader {
            stem: stem.to_owned(),
            path: entry_path.to_path_buf(),
            imports: expanded.imports,
            compiled,
            cache_hit: true,
            gate_hits,
        });
    }

    let mut gate_hits = vec![false; HOST_LAYOUT_GATE.len()];
    let display_name = entry_path.display().to_string();
    let compiled = compile_wgsl(
        &expanded.source,
        &display_name,
        stem,
        val_exe,
        Some(&mut gate_hits),
    )?;

    if let Some(dir) = cache_dir {
        // 缓存写盘属纯加速优化：磁盘只读或并发重命名竞争时不阻断渲染器启动。
        let _ = write_cache_file(&cache_file_path(dir, stem), &key, &compiled, &gate_hits);
    }

    Ok(LoadedShader {
        stem: stem.to_owned(),
        path: entry_path.to_path_buf(),
        imports: expanded.imports,
        compiled,
        cache_hit: false,
        gate_hits,
    })
}

/// 多核并行加载整个 `shaders/` 目录：命中缓存秒读、未命中并行编译写回，最后复核全部布局守卫命中。
pub fn load_shaders_from_dir(
    shaders_dir: &Path,
    cache_dir: Option<&Path>,
    val_exe: Option<&Path>,
) -> Result<LoadedShaderDir, ShaderCompileError> {
    let started = Instant::now();
    let common_dir = shaders_dir.join("common");
    let entries = discover_shader_entries(shaders_dir)?;
    if let Some(dir) = cache_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    let total = entries.len();
    let worker_count = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .clamp(1, 16)
        .min(total.max(1));

    let next_idx = AtomicUsize::new(0);
    let mut slots: Vec<Option<Result<LoadedShader, ShaderCompileError>>> =
        (0..total).map(|_| None).collect();

    if worker_count <= 1 {
        for (i, entry) in entries.iter().enumerate() {
            slots[i] = Some(load_or_compile_entry(
                &entry.path,
                &common_dir,
                &entry.stem,
                cache_dir,
                val_exe,
            ));
        }
    } else {
        let entries_ref = &entries;
        let common_ref = common_dir.as_path();
        let mut results: Vec<Vec<(usize, Result<LoadedShader, ShaderCompileError>)>> =
            std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(worker_count);
                for _ in 0..worker_count {
                    handles.push(scope.spawn(|| {
                        let mut local = Vec::new();
                        loop {
                            let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                            if idx >= total {
                                break;
                            }
                            let entry = &entries_ref[idx];
                            let res = load_or_compile_entry(
                                &entry.path,
                                common_ref,
                                &entry.stem,
                                cache_dir,
                                val_exe,
                            );
                            local.push((idx, res));
                        }
                        local
                    }));
                }
                handles
                    .into_iter()
                    .map(|h| {
                        h.join().unwrap_or_else(|_| {
                            vec![(
                                0,
                                Err(ShaderCompileError::SpvWrite {
                                    stem: "<worker>".to_owned(),
                                    message: "着色器并行编译工作线程意外中止".to_owned(),
                                }),
                            )]
                        })
                    })
                    .collect()
            });
        for chunk in results.drain(..) {
            for (idx, res) in chunk {
                slots[idx] = Some(res);
            }
        }
    }

    let mut shaders = Vec::with_capacity(total);
    let mut total_gate_hits = vec![false; HOST_LAYOUT_GATE.len()];
    let mut cache_hits = 0usize;
    let mut compiled_count = 0usize;

    for slot in slots {
        let loaded = slot.expect("并行槽位必须已填满")?;
        if loaded.cache_hit {
            cache_hits += 1;
        } else {
            compiled_count += 1;
        }
        for (dst, &hit) in total_gate_hits.iter_mut().zip(loaded.gate_hits.iter()) {
            *dst |= hit;
        }
        shaders.push(loaded);
    }

    check_all_gates_hit(&total_gate_hits)?;

    Ok(LoadedShaderDir {
        shaders,
        stats: LoadDirStats {
            total,
            cache_hits,
            compiled_count,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        },
    })
}

fn write_cache_file(
    path: &Path,
    key: &[u8; DIGEST_LEN],
    compiled: &CompiledShader,
    gate_hits: &[bool],
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let payload = encode_payload(compiled, gate_hits);
    let payload_hash = sha256_bytes(&payload);

    let mut buf = Vec::with_capacity(HEADER_LEN + payload.len());
    buf.extend_from_slice(CACHE_MAGIC);
    buf.extend_from_slice(key);
    buf.extend_from_slice(&payload_hash);
    buf.extend_from_slice(&payload);

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        "{}.tmp.{}.{seq}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("shader"),
        std::process::id(),
    );
    let tmp_path = path.with_file_name(tmp_name);
    std::fs::write(&tmp_path, &buf)?;
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

fn read_cache_file(
    path: &Path,
    expected_key: &[u8; DIGEST_LEN],
    expected_stem: &str,
) -> Option<(CompiledShader, Vec<bool>)> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < HEADER_LEN {
        return None;
    }
    if &bytes[..8] != CACHE_MAGIC {
        return None;
    }
    if &bytes[8..8 + DIGEST_LEN] != expected_key {
        return None;
    }
    let stored_payload_hash = &bytes[8 + DIGEST_LEN..HEADER_LEN];
    let payload = &bytes[HEADER_LEN..];
    if sha256_bytes(payload).as_slice() != stored_payload_hash {
        return None;
    }
    decode_payload(payload, expected_stem)
}

fn encode_payload(compiled: &CompiledShader, gate_hits: &[bool]) -> Vec<u8> {
    let mut out = Vec::with_capacity(compiled.spv_words.len() * 4 + 256);
    out.push(match compiled.patch {
        PatchOutcome::NativePassed => 0,
        PatchOutcome::PatchedAndPassed => 1,
        PatchOutcome::UnconditionalPatchWithoutValidator => 2,
    });
    push_u32(&mut out, gate_hits.len() as u32);
    for &hit in gate_hits {
        out.push(u8::from(hit));
    }
    push_str(&mut out, &compiled.abi.name);
    push_u32(&mut out, compiled.abi.entries.len() as u32);
    for entry in &compiled.abi.entries {
        push_str(&mut out, &entry.name);
        out.push(match entry.stage {
            ShaderStageKind::Vertex => 0,
            ShaderStageKind::Fragment => 1,
            ShaderStageKind::Compute => 2,
        });
        push_u32(&mut out, entry.immediate_size);
        push_u32(&mut out, entry.color_outputs);
        push_u32(&mut out, entry.resources.len() as u32);
        for res in &entry.resources {
            push_u32(&mut out, res.set);
            push_u32(&mut out, res.binding);
            out.push(match res.kind {
                ShaderDescKind::UniformBuffer => 0,
                ShaderDescKind::StorageBuffer => 1,
                ShaderDescKind::SampledImage => 2,
                ShaderDescKind::StorageImage => 3,
                ShaderDescKind::Sampler => 4,
                ShaderDescKind::AccelerationStructure => 5,
            });
            out.push(match res.array {
                ShaderArrayShape::Single => 0,
                ShaderArrayShape::Runtime => 1,
            });
        }
    }
    push_u32(&mut out, compiled.spv_words.len() as u32);
    for &w in &compiled.spv_words {
        push_u32(&mut out, w);
    }
    out
}

fn decode_payload(mut data: &[u8], expected_stem: &str) -> Option<(CompiledShader, Vec<bool>)> {
    let patch = match take_u8(&mut data)? {
        0 => PatchOutcome::NativePassed,
        1 => PatchOutcome::PatchedAndPassed,
        2 => PatchOutcome::UnconditionalPatchWithoutValidator,
        _ => return None,
    };
    let gate_len = take_u32(&mut data)? as usize;
    if gate_len != HOST_LAYOUT_GATE.len() {
        return None;
    }
    let mut gate_hits = Vec::with_capacity(gate_len);
    for _ in 0..gate_len {
        let b = take_u8(&mut data)?;
        if b > 1 {
            return None;
        }
        gate_hits.push(b == 1);
    }
    let name = take_str(&mut data)?;
    if name != expected_stem {
        return None;
    }
    let entry_count = take_u32(&mut data)? as usize;
    let mut entries = Vec::with_capacity(entry_count);
    for _ in 0..entry_count {
        let entry_name = take_str(&mut data)?;
        let stage = match take_u8(&mut data)? {
            0 => ShaderStageKind::Vertex,
            1 => ShaderStageKind::Fragment,
            2 => ShaderStageKind::Compute,
            _ => return None,
        };
        let immediate_size = take_u32(&mut data)?;
        let color_outputs = take_u32(&mut data)?;
        let res_count = take_u32(&mut data)? as usize;
        let mut resources = Vec::with_capacity(res_count);
        for _ in 0..res_count {
            let set = take_u32(&mut data)?;
            let binding = take_u32(&mut data)?;
            let kind = match take_u8(&mut data)? {
                0 => ShaderDescKind::UniformBuffer,
                1 => ShaderDescKind::StorageBuffer,
                2 => ShaderDescKind::SampledImage,
                3 => ShaderDescKind::StorageImage,
                4 => ShaderDescKind::Sampler,
                5 => ShaderDescKind::AccelerationStructure,
                _ => return None,
            };
            let array = match take_u8(&mut data)? {
                0 => ShaderArrayShape::Single,
                1 => ShaderArrayShape::Runtime,
                _ => return None,
            };
            resources.push(ReflectedResource {
                set,
                binding,
                kind,
                array,
            });
        }
        entries.push(ReflectedEntry {
            name: entry_name,
            stage,
            immediate_size,
            color_outputs,
            resources,
        });
    }
    let word_count = take_u32(&mut data)? as usize;
    if data.len() != word_count.checked_mul(4)? {
        return None;
    }
    let mut spv_words = Vec::with_capacity(word_count);
    for chunk in data.as_chunks::<4>().0 {
        spv_words.push(u32::from_le_bytes(*chunk));
    }
    Some((
        CompiledShader {
            spv_words,
            abi: ReflectedShader { name, entries },
            patch,
        },
        gate_hits,
    ))
}

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_str(out: &mut Vec<u8>, s: &str) {
    push_u32(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

fn take_u8(data: &mut &[u8]) -> Option<u8> {
    let (&first, rest) = data.split_first()?;
    *data = rest;
    Some(first)
}

fn take_u32(data: &mut &[u8]) -> Option<u32> {
    if data.len() < 4 {
        return None;
    }
    let (head, rest) = data.split_at(4);
    *data = rest;
    Some(u32::from_le_bytes([head[0], head[1], head[2], head[3]]))
}

fn take_str(data: &mut &[u8]) -> Option<String> {
    let len = take_u32(data)? as usize;
    if data.len() < len {
        return None;
    }
    let (head, rest) = data.split_at(len);
    *data = rest;
    std::str::from_utf8(head).ok().map(str::to_owned)
}
