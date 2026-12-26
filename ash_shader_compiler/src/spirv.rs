//! WGSL → naga IR 校验 → SPIR-V 生成、可选 `spirv-val` 校验与 `SPV_EXT_descriptor_indexing` 最小补丁。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use naga::back::spv;
use naga::valid::{Capabilities, ValidationFlags, Validator};

use crate::abi::{reflect_abi, ReflectedShader};
use crate::error::ShaderCompileError;
use crate::host_layout::{check_host_layout, HostLayoutGate};

// SPIR-V 规范固定常量。
const OP_CAPABILITY: u16 = 17;
const OP_EXTENSION: u16 = 10;
const CAP_RUNTIME_DESCRIPTOR_ARRAY: u32 = 5302;
const CAP_SAMPLED_IMAGE_ARRAY_NON_UNIFORM: u32 = 5307;
const EXT_DESCRIPTOR_INDEXING: &str = "SPV_EXT_descriptor_indexing";

static VAL_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// `gate_and_patch` 的补丁决策轨迹（供运行期加载日志与热重载诊断使用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatchOutcome {
    /// `spirv-val` 判定原生输出已合法，未打补丁。
    NativePassed,
    /// 原生输出被 `spirv-val` 拒，打补丁后复验通过。
    PatchedAndPassed,
    /// 未找到 `spirv-val`，按降级路径无条件打补丁。
    UnconditionalPatchWithoutValidator,
}

/// 单模块编译与反射产物（尚未写盘）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledShader {
    /// SPIR-V 32 位词流（已按需完成能力补丁与校验）。
    pub spv_words: Vec<u32>,
    /// 该模块的逐入口 ABI 反射表。
    pub abi: ReflectedShader,
    /// `spirv-val` 与补丁结果。
    pub patch: PatchOutcome,
}

/// 展开后的 WGSL → 原始 SPIR-V 词流 + 反射 ABI（不含 `spirv-val` 补丁步骤）。
pub fn compile_wgsl_raw(
    source: &str,
    display_name: &str,
    stem: &str,
    gates: &[HostLayoutGate],
    gate_hits: Option<&mut [bool]>,
) -> Result<(Vec<u32>, ReflectedShader), ShaderCompileError> {
    let module = naga::front::wgsl::parse_str(source).map_err(|e| ShaderCompileError::WgslParse {
        stem: stem.to_owned(),
        message: e.emit_to_string_with_path(source, display_name),
    })?;
    check_host_layout(&module, stem, gates, gate_hits)?;
    // 能力面与 bindless + inline ray query 一致；naga 能力是上限，未用到时多开不报错。
    let caps = Capabilities::IMMEDIATES
        | Capabilities::TEXTURE_AND_SAMPLER_BINDING_ARRAY
        | Capabilities::TEXTURE_AND_SAMPLER_BINDING_ARRAY_NON_UNIFORM_INDEXING
        | Capabilities::RAY_QUERY;
    let mut validator = Validator::new(ValidationFlags::all(), caps);
    let info = validator
        .validate(&module)
        .map_err(|e| ShaderCompileError::NagaValidate {
            stem: stem.to_owned(),
            message: e.emit_to_string_with_path(source, display_name),
        })?;
    let mut options = spv::Options::default();
    // 坑：全部管线的正高度 viewport 朝向依赖 naga 对 @builtin(position) 注入的 Y 翻转；
    // 显式写出防默认值变动后画面整体上下颠倒。
    options
        .flags
        .insert(spv::WriterFlags::ADJUST_COORDINATE_SPACE);
    let words =
        spv::write_vec(&module, &info, &options, None).map_err(|e| ShaderCompileError::SpvWrite {
            stem: stem.to_owned(),
            message: e.to_string(),
        })?;
    let abi = reflect_abi(&module, &info, stem)?;
    Ok((words, abi))
}

/// 一步完成 WGSL 解析、布局守卫、naga 校验、SPIR-V 生成、ABI 反射与 `spirv-val`/补丁。
pub fn compile_wgsl(
    source: &str,
    display_name: &str,
    stem: &str,
    val_exe: Option<&Path>,
    gates: &[HostLayoutGate],
    gate_hits: Option<&mut [bool]>,
) -> Result<CompiledShader, ShaderCompileError> {
    let (raw_words, abi) = compile_wgsl_raw(source, display_name, stem, gates, gate_hits)?;
    let (spv_words, patch) = gate_and_patch(raw_words, stem, val_exe)?;
    Ok(CompiledShader {
        spv_words,
        abi,
        patch,
    })
}

/// SPIR-V 词流 → 小端字节。
#[must_use]
pub fn words_to_bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// `spirv-val` 校验 + 按需补丁（原生被 VUID-04680 拒 → 打补丁 → 复跑）。
/// 无 `spirv-val` 时无条件打补丁，合法性留待运行期验证层兜底。
pub fn gate_and_patch(
    words: Vec<u32>,
    stem: &str,
    val_exe: Option<&Path>,
) -> Result<(Vec<u32>, PatchOutcome), ShaderCompileError> {
    let Some(val_exe) = val_exe else {
        return Ok((
            patch_descriptor_indexing(&words),
            PatchOutcome::UnconditionalPatchWithoutValidator,
        ));
    };
    match run_spirv_val(val_exe, &words) {
        Ok(()) => Ok((words, PatchOutcome::NativePassed)),
        Err(native_error) => {
            let patched = patch_descriptor_indexing(&words);
            if let Err(patch_error) = run_spirv_val(val_exe, &patched) {
                return Err(ShaderCompileError::SpirvValidationFailed {
                    stem: stem.to_owned(),
                    native_error,
                    patch_error,
                });
            }
            Ok((patched, PatchOutcome::PatchedAndPassed))
        }
    }
}

/// 定位 Vulkan SDK 的 `spirv-val`：按 `VULKAN_SDK` 环境变量 → `PATH` → Windows `C:/VulkanSDK/*` 最高版本依次探测。
#[must_use]
pub fn locate_spirv_val() -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        "spirv-val.exe"
    } else {
        "spirv-val"
    };
    if let Ok(sdk) = std::env::var("VULKAN_SDK") {
        let bin_dir = if cfg!(windows) { "Bin" } else { "bin" };
        let p = PathBuf::from(sdk).join(bin_dir).join(exe_name);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if cfg!(windows)
        && let Ok(entries) = std::fs::read_dir("C:/VulkanSDK")
    {
        let mut candidates: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let p = e.path().join("Bin").join(exe_name);
                p.is_file()
                    .then(|| (e.file_name().to_string_lossy().into_owned(), p))
            })
            .collect();
        candidates.sort_by(|a, b| b.0.cmp(&a.0));
        if let Some((_, best)) = candidates.into_iter().next() {
            return Some(best);
        }
    }
    None
}

/// 跑一次 `spirv-val --target-env vulkan1.3`，被拒时返回错误文本。
fn run_spirv_val(val_exe: &Path, words: &[u32]) -> Result<(), String> {
    let seq = VAL_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let spv_path = std::env::temp_dir().join(format!(
        "ash_shader_val_{}_{}.spv",
        std::process::id(),
        seq
    ));
    std::fs::write(&spv_path, words_to_bytes(words))
        .map_err(|e| format!("写临时 .spv 失败: {e}"))?;
    let result = std::process::Command::new(val_exe)
        .arg("--target-env")
        .arg("vulkan1.3")
        .arg(&spv_path)
        .output();
    let _ = std::fs::remove_file(&spv_path);
    match result {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => {
            let mut text = String::from_utf8_lossy(&o.stderr).into_owned();
            if text.trim().is_empty() {
                text = String::from_utf8_lossy(&o.stdout).into_owned();
            }
            Err(text)
        }
        Err(e) => Err(format!("spawn spirv-val 失败: {e}")),
    }
}

/// 最小确定性补丁：在 capability 段注入缺失的
/// `RuntimeDescriptorArray` / `SampledImageArrayNonUniformIndexing`，
/// 并在 extension 段注入 `SPV_EXT_descriptor_indexing`（幂等）。
#[must_use]
pub fn patch_descriptor_indexing(words: &[u32]) -> Vec<u32> {
    if words.len() < 5 {
        return words.to_vec();
    }
    let mut caps_present: Vec<u32> = Vec::new();
    let mut exts_present: Vec<String> = Vec::new();
    let mut pos = 5usize; // 跳过 5 字 SPIR-V 头
    while pos < words.len() {
        let word0 = words[pos];
        let wc = (word0 >> 16) as usize;
        if (word0 & 0xFFFF) as u16 == OP_CAPABILITY && wc >= 2 && pos + wc <= words.len() {
            caps_present.push(words[pos + 1]);
            pos += wc;
        } else {
            break;
        }
    }
    let cap_insert = pos;
    let mut ext_insert = cap_insert;
    while ext_insert < words.len() {
        let word0 = words[ext_insert];
        let wc = (word0 >> 16) as usize;
        if (word0 & 0xFFFF) as u16 == OP_EXTENSION && wc >= 2 && ext_insert + wc <= words.len() {
            exts_present.push(decode_spv_string(&words[ext_insert + 1..ext_insert + wc]));
            ext_insert += wc;
        } else {
            break;
        }
    }
    let mut extra_caps: Vec<u32> = Vec::new();
    for cap in [
        CAP_RUNTIME_DESCRIPTOR_ARRAY,
        CAP_SAMPLED_IMAGE_ARRAY_NON_UNIFORM,
    ] {
        if !caps_present.contains(&cap) {
            extra_caps.push((2u32 << 16) | u32::from(OP_CAPABILITY));
            extra_caps.push(cap);
        }
    }
    let mut extra_exts: Vec<u32> = Vec::new();
    if !exts_present.iter().any(|e| e == EXT_DESCRIPTOR_INDEXING) {
        let name = EXT_DESCRIPTOR_INDEXING.as_bytes();
        let word_count = 1 + (name.len() + 1).div_ceil(4);
        extra_exts.push((word_count as u32) << 16 | u32::from(OP_EXTENSION));
        let mut buf = name.to_vec();
        buf.push(0);
        buf.resize(buf.len().next_multiple_of(4), 0);
        for chunk in buf.as_chunks::<4>().0 {
            extra_exts.push(u32::from_le_bytes(*chunk));
        }
    }
    let mut out = Vec::with_capacity(words.len() + extra_caps.len() + extra_exts.len());
    out.extend_from_slice(&words[..cap_insert]);
    out.extend_from_slice(&extra_caps);
    out.extend_from_slice(&words[cap_insert..ext_insert]);
    out.extend_from_slice(&extra_exts);
    out.extend_from_slice(&words[ext_insert..]);
    out
}

/// SPIR-V 字符串字面量解码：NUL 结尾、每字 4 字节小端、零填充。
fn decode_spv_string(ws: &[u32]) -> String {
    let mut bytes = Vec::new();
    for &w in ws {
        for b in w.to_le_bytes() {
            if b == 0 {
                return String::from_utf8_lossy(&bytes).into_owned();
            }
            bytes.push(b);
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
