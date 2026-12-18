//! `ash_renderer` 运行期外部着色器加载与热重载共用的 WGSL 编译、公共片段展开、内容哈希磁盘缓存与 ABI 反射模块。
//!
//! 职责边界：
//! - 扫描入口 `.wgsl` 与递归展开 `// #import <name>`（同时产出公共片段依赖清单）；
//! - 用精确锁版的 `naga 30.0.1` 做 WGSL 解析、跨端结构体布局守卫、IR 校验与 SPIR-V 输出；
//! - 反射逐入口点资源使用、push 大小与片段颜色输出数；
//! - 按需调用 `spirv-val` 并打上幂等的 `SPV_EXT_descriptor_indexing` 能力补丁；
//! - 按展开后源码内容哈希读写本地磁盘缓存（`<stem>.ashspv`）与多核并行全目录加载。
//!
//! 全部公共接口均返回 `Result<_, ShaderCompileError>`，零内部 panic。

mod abi;
mod cache;
mod error;
mod host_layout;
mod imports;
mod sha256;
mod spirv;

use std::path::Path;

pub use abi::{
    reflect_abi, ReflectedEntry, ReflectedResource, ReflectedShader, ShaderArrayShape,
    ShaderDescKind, ShaderStageKind,
};
pub use cache::{
    cache_file_path, compile_entry_and_cache, compute_cache_key, load_or_compile_entry,
    load_shaders_from_dir, LoadDirStats, LoadedShader, LoadedShaderDir,
};
pub use error::ShaderCompileError;
pub use host_layout::{check_all_gates_hit, check_host_layout, HostLayoutGate, HOST_LAYOUT_GATE};
pub use imports::{
    common_fragment_path, discover_shader_entries, expand_imports, is_valid_import_name,
    ExpandedShader, ShaderEntryFile, IMPORT_DIRECTIVE,
};
pub use spirv::{
    compile_wgsl, compile_wgsl_raw, gate_and_patch, locate_spirv_val, patch_descriptor_indexing,
    words_to_bytes, CompiledShader, PatchOutcome,
};

/// 一步从磁盘入口文件完成 `#import` 展开、WGSL 编译、布局守卫、ABI 反射与 `spirv-val`/补丁。
pub fn compile_entry_file(
    entry_path: &Path,
    common_dir: &Path,
    stem: &str,
    val_exe: Option<&Path>,
) -> Result<(ExpandedShader, CompiledShader), ShaderCompileError> {
    let expanded = expand_imports(entry_path, common_dir)?;
    let display_name = entry_path.display().to_string();
    let compiled = compile_wgsl(&expanded.source, &display_name, stem, val_exe, None)?;
    Ok((expanded, compiled))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_workspace(tag: &str) -> PathBuf {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ash_shader_compiler_test_{tag}_{}_{}",
            std::process::id(),
            seq
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("common")).expect("建临时测试目录");
        dir
    }

    #[test]
    fn expand_imports_dedups_and_tracks_transitive_fragments() {
        let root = temp_workspace("imports");
        std::fs::write(root.join("common/leaf.wgsl"), "const LEAF: f32 = 1.0;\n").unwrap();
        std::fs::write(
            root.join("common/mid.wgsl"),
            "// #import leaf\nconst MID: f32 = LEAF;\n",
        )
        .unwrap();
        let entry = root.join("main.wgsl");
        std::fs::write(
            &entry,
            "// #import mid\n// #import leaf\n@compute @workgroup_size(1)\nfn cs_main() {}\n",
        )
        .unwrap();

        let expanded = expand_imports(&entry, &root.join("common")).expect("正常展开");
        assert_eq!(expanded.imports, vec!["leaf".to_owned(), "mid".to_owned()]);
        assert_eq!(expanded.source.matches("const LEAF").count(), 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn expand_imports_rejects_cycle_and_invalid_name() {
        let root = temp_workspace("cycle");
        std::fs::write(root.join("common/a.wgsl"), "// #import b\n").unwrap();
        std::fs::write(root.join("common/b.wgsl"), "// #import a\n").unwrap();
        let entry = root.join("entry.wgsl");
        std::fs::write(&entry, "// #import a\n").unwrap();

        let err = expand_imports(&entry, &root.join("common")).unwrap_err();
        assert!(matches!(err, ShaderCompileError::CyclicImport { .. }));

        std::fs::write(&entry, "// #import ../escape\n").unwrap();
        let err = expand_imports(&entry, &root.join("common")).unwrap_err();
        assert!(matches!(err, ShaderCompileError::InvalidImportName { .. }));

        for bad in ["/leading", "trailing/", "a//b", "win\\sep", "sub/file.wgsl"] {
            assert!(!is_valid_import_name(bad), "应拒绝非法片段名 `{bad}`");
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn expand_imports_supports_nested_common_subdirectories() {
        let root = temp_workspace("nested");
        std::fs::create_dir_all(root.join("common/core")).unwrap();
        std::fs::create_dir_all(root.join("common/post")).unwrap();
        std::fs::write(
            root.join("common/core/math.wgsl"),
            "const MY_PI: f32 = 3.14159;\n",
        )
        .unwrap();
        std::fs::write(
            root.join("common/post/tone.wgsl"),
            "// #import core/math\nconst HALF_PI: f32 = MY_PI * 0.5;\n",
        )
        .unwrap();
        let entry = root.join("main.wgsl");
        std::fs::write(
            &entry,
            "// #import post/tone\n// #import core/math\n@compute @workgroup_size(1)\nfn cs_main() {}\n",
        )
        .unwrap();

        let expanded = expand_imports(&entry, &root.join("common")).expect("子目录展开成功");
        assert_eq!(
            expanded.imports,
            vec!["core/math".to_owned(), "post/tone".to_owned()]
        );
        assert_eq!(expanded.source.matches("const MY_PI").count(), 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compile_wgsl_reflects_abi_and_catches_host_layout_drift() {
        let valid_wgsl = r#"
struct PushPrefilter {
    perceptual_roughness: f32,
    sample_count: u32,
}
var<immediate> pc: PushPrefilter;
@group(0) @binding(0) var<storage, read_write> out_buf: array<f32>;

@compute @workgroup_size(1)
fn cs_main() {
    out_buf[0] = pc.perceptual_roughness + f32(pc.sample_count);
}
"#;
        let compiled = compile_wgsl(valid_wgsl, "prefilter.wgsl", "prefilter", None, None)
            .expect("合法 WGSL 编译");
        assert_eq!(compiled.abi.name, "prefilter");
        assert_eq!(compiled.abi.entries.len(), 1);
        let entry = &compiled.abi.entries[0];
        assert_eq!(entry.name, "cs_main");
        assert_eq!(entry.stage, ShaderStageKind::Compute);
        assert_eq!(entry.immediate_size, 8);
        assert_eq!(entry.color_outputs, 0);
        assert_eq!(entry.resources.len(), 1);
        assert_eq!(entry.resources[0].kind, ShaderDescKind::StorageBuffer);
        // 补丁幂等性：再次打补丁词流保持一致
        let repatched = patch_descriptor_indexing(&compiled.spv_words);
        assert_eq!(repatched, compiled.spv_words);

        // 破坏 PushPrefilter 字段顺序/大小，必须被 HOST_LAYOUT_GATE 拦截
        let broken_layout = r#"
struct PushPrefilter {
    perceptual_roughness: f32,
    extra_pad: u32,
    sample_count: u32,
}
var<immediate> pc: PushPrefilter;
@compute @workgroup_size(1)
fn cs_main() {
    let _x = pc.perceptual_roughness;
}
"#;
        let err = compile_wgsl(broken_layout, "prefilter.wgsl", "prefilter", None, None)
            .unwrap_err();
        assert!(matches!(
            err,
            ShaderCompileError::HostLayoutViolation { .. }
        ));
    }

    #[test]
    fn disk_cache_hits_invalidates_dependents_and_recovers_from_corruption() {
        let root = temp_workspace("disk_cache");
        let cache_dir = root.join("cache");
        let common_dir = root.join("common");
        std::fs::write(common_dir.join("shared.wgsl"), "const SCALE: f32 = 1.0;\n").unwrap();
        let entry_a = root.join("entry_a.wgsl");
        let entry_b = root.join("entry_b.wgsl");
        std::fs::write(
            &entry_a,
            "// #import shared\n@group(0) @binding(0) var<storage, read_write> out_a: array<f32>;\n@compute @workgroup_size(1)\nfn cs_main() { out_a[0] = SCALE; }\n",
        )
        .unwrap();
        std::fs::write(
            &entry_b,
            "@group(0) @binding(0) var<storage, read_write> out_b: array<f32>;\n@compute @workgroup_size(1)\nfn cs_main() { out_b[0] = 2.0; }\n",
        )
        .unwrap();

        // 1. 首次冷加载：两者均现编并落盘缓存
        let first_a =
            load_or_compile_entry(&entry_a, &common_dir, "entry_a", Some(&cache_dir), None)
                .expect("冷编 entry_a");
        let first_b =
            load_or_compile_entry(&entry_b, &common_dir, "entry_b", Some(&cache_dir), None)
                .expect("冷编 entry_b");
        assert!(!first_a.cache_hit);
        assert!(!first_b.cache_hit);

        // 2. 二次热加载：均命中缓存且 SPIR-V/ABI 完全一致
        let second_a =
            load_or_compile_entry(&entry_a, &common_dir, "entry_a", Some(&cache_dir), None)
                .expect("热读 entry_a");
        let second_b =
            load_or_compile_entry(&entry_b, &common_dir, "entry_b", Some(&cache_dir), None)
                .expect("热读 entry_b");
        assert!(second_a.cache_hit);
        assert!(second_b.cache_hit);
        assert_eq!(second_a.compiled, first_a.compiled);
        assert_eq!(second_b.compiled, first_b.compiled);

        // 3. 修改公共片段：仅依赖它的 entry_a 失效重编，无关的 entry_b 继续命中缓存
        std::fs::write(common_dir.join("shared.wgsl"), "const SCALE: f32 = 3.0;\n").unwrap();
        let third_a =
            load_or_compile_entry(&entry_a, &common_dir, "entry_a", Some(&cache_dir), None)
                .expect("重编 entry_a");
        let third_b =
            load_or_compile_entry(&entry_b, &common_dir, "entry_b", Some(&cache_dir), None)
                .expect("entry_b 仍命中缓存");
        assert!(!third_a.cache_hit);
        assert!(third_b.cache_hit);
        assert_ne!(third_a.compiled.spv_words, first_a.compiled.spv_words);

        // 4. 破坏缓存文件：静默忽略坏缓存并回退重编，随后恢复可命中
        let bad_cache = cache_file_path(&cache_dir, "entry_b");
        let mut corrupted = std::fs::read(&bad_cache).unwrap();
        let last = corrupted.len() - 1;
        corrupted[last] ^= 0xFF;
        std::fs::write(&bad_cache, &corrupted).unwrap();
        let recovered_b =
            load_or_compile_entry(&entry_b, &common_dir, "entry_b", Some(&cache_dir), None)
                .expect("坏缓存自动回退重编");
        assert!(!recovered_b.cache_hit);
        assert_eq!(recovered_b.compiled, first_b.compiled);
        let rehit_b =
            load_or_compile_entry(&entry_b, &common_dir, "entry_b", Some(&cache_dir), None)
                .expect("修复后再次命中缓存");
        assert!(rehit_b.cache_hit);

        // 5. 校验模式变化时缓存键不同
        assert_ne!(
            compute_cache_key("entry_a", "abc", false),
            compute_cache_key("entry_a", "abc", true)
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
