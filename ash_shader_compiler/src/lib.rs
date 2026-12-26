//! `ash_renderer` 运行期外部着色器加载与热重载共用的 WGSL 编译、公共片段展开、内容哈希磁盘缓存与 ABI 反射模块。
//!
//! 职责边界：
//! - 扫描入口 `.wgsl` 与递归展开 `// #import <name>`（同时产出公共片段依赖清单）；
//! - 用精确锁版的 `naga 30.0.1` 做 WGSL 解析、跨端结构体布局守卫、IR 校验与 SPIR-V 输出；
//! - 反射逐入口点资源使用、push 大小与片段连续颜色输出数；
//! - 按需调用 `spirv-val` 并打上幂等的 `SPV_EXT_descriptor_indexing` 能力补丁；
//! - 按展开后源码内容哈希读写本地磁盘缓存（`<stem>.ashspv`）与多核并行全目录加载。
//!
//! 本包零业务类型耦合：跨端布局守卫由各渲染子包自声明切片并由上层 `registry` 汇总注入。
//! 全部公共接口均返回 `Result<_, ShaderCompileError>`，零内部 panic。

mod abi;
mod cache;
mod error;
mod host_layout;
mod imports;
mod sha256;
mod spirv;

pub use abi::{
    reflect_abi, ReflectedEntry, ReflectedResource, ReflectedShader, ShaderArrayShape,
    ShaderDescKind, ShaderStageKind,
};
pub use cache::{
    cache_file_path, compile_entries_parallel, compile_entry_and_cache, compute_cache_key,
    load_or_compile_entry, load_shaders_from_dir, LoadDirStats, LoadedShader, LoadedShaderDir,
};
pub use error::ShaderCompileError;
pub use host_layout::{check_all_gates_hit, check_host_layout, HostLayoutGate};
pub use imports::{
    common_fragment_path, discover_shader_entries, expand_imports, is_valid_import_name,
    ExpandedShader, ShaderEntryFile, IMPORT_DIRECTIVE,
};
pub use spirv::{
    compile_wgsl, compile_wgsl_raw, gate_and_patch, locate_spirv_val, patch_descriptor_indexing,
    words_to_bytes, CompiledShader, PatchOutcome,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    const SAMPLE_GATES: &[HostLayoutGate] = &[HostLayoutGate {
        stem: Some("prefilter"),
        name: "PushPrefilter",
        wgsl_span: 8,
        host_size: 8,
        fields: &[("perceptual_roughness", 0), ("sample_count", 4)],
    }];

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
    fn expand_imports_dedups_tracks_transitive_and_handles_utf8_bom() {
        let root = temp_workspace("imports");
        std::fs::write(root.join("common/leaf.wgsl"), "const LEAF: f32 = 1.0;\n").unwrap();
        std::fs::write(
            root.join("common/mid.wgsl"),
            "\u{feff}// #import leaf\nconst MID: f32 = LEAF;\n",
        )
        .unwrap();
        let entry = root.join("main.wgsl");
        std::fs::write(
            &entry,
            "\u{feff}// #import mid\n// #import leaf\n@compute @workgroup_size(1)\nfn cs_main() {}\n",
        )
        .unwrap();

        let expanded = expand_imports(&entry, &root.join("common")).expect("正常展开含 BOM 源码");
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
    fn compile_wgsl_reflects_abi_and_catches_host_layout_drift_and_rename() {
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
        let compiled = compile_wgsl(
            valid_wgsl,
            "prefilter.wgsl",
            "prefilter",
            None,
            SAMPLE_GATES,
            None,
        )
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
        let repatched = patch_descriptor_indexing(&compiled.spv_words);
        assert_eq!(repatched, compiled.spv_words);

        // 破坏字段偏移必须被拦截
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
        let err = compile_wgsl(
            broken_layout,
            "prefilter.wgsl",
            "prefilter",
            None,
            SAMPLE_GATES,
            None,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            ShaderCompileError::HostLayoutViolation { .. }
        ));

        // 单文件改结构体名绕过专属 stem 守卫也必须被拦截
        let renamed_struct = r#"
struct PushPrefilterRenamed {
    perceptual_roughness: f32,
    sample_count: u32,
}
var<immediate> pc: PushPrefilterRenamed;
@compute @workgroup_size(1)
fn cs_main() {
    let _x = pc.perceptual_roughness;
}
"#;
        let err = compile_wgsl(
            renamed_struct,
            "prefilter.wgsl",
            "prefilter",
            None,
            SAMPLE_GATES,
            None,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            ShaderCompileError::HostLayoutViolation { .. }
        ));
    }

    #[test]
    fn abi_rejects_sparse_fragment_locations_and_patch_survives_truncated_spv() {
        let bad_single = r#"
@fragment
fn fs_main() -> @location(1) vec4<f32> {
    return vec4<f32>(1.0);
}
"#;
        let err = compile_wgsl(bad_single, "bad.wgsl", "bad", None, &[], None).unwrap_err();
        assert!(matches!(err, ShaderCompileError::UnsupportedAbi { .. }));

        let bad_sparse = r#"
struct Out {
    @location(0) a: vec4<f32>,
    @location(2) b: vec4<f32>,
}
@fragment
fn fs_main() -> Out {
    return Out(vec4<f32>(1.0), vec4<f32>(1.0));
}
"#;
        let err = compile_wgsl(bad_sparse, "sparse.wgsl", "sparse", None, &[], None).unwrap_err();
        assert!(matches!(err, ShaderCompileError::UnsupportedAbi { .. }));

        // 截断的 OP_CAPABILITY 声明超大 wc（如 999），补丁不得越界切片 panic
        let truncated = vec![0x0723_0203, 0x0001_0300, 0, 1, 0, (999u32 << 16) | 17u32, 1];
        let patched = patch_descriptor_indexing(&truncated);
        assert!(patched.len() >= truncated.len());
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

        let first_a =
            load_or_compile_entry(&entry_a, &common_dir, "entry_a", Some(&cache_dir), None, &[])
                .expect("冷编 entry_a");
        let first_b =
            load_or_compile_entry(&entry_b, &common_dir, "entry_b", Some(&cache_dir), None, &[])
                .expect("冷编 entry_b");
        assert!(!first_a.cache_hit);
        assert!(!first_b.cache_hit);

        let second_a =
            load_or_compile_entry(&entry_a, &common_dir, "entry_a", Some(&cache_dir), None, &[])
                .expect("热读 entry_a");
        let second_b =
            load_or_compile_entry(&entry_b, &common_dir, "entry_b", Some(&cache_dir), None, &[])
                .expect("热读 entry_b");
        assert!(second_a.cache_hit);
        assert!(second_b.cache_hit);
        assert_eq!(second_a.compiled, first_a.compiled);
        assert_eq!(second_b.compiled, first_b.compiled);

        std::fs::write(common_dir.join("shared.wgsl"), "const SCALE: f32 = 3.0;\n").unwrap();
        let third_a =
            load_or_compile_entry(&entry_a, &common_dir, "entry_a", Some(&cache_dir), None, &[])
                .expect("重编 entry_a");
        let third_b =
            load_or_compile_entry(&entry_b, &common_dir, "entry_b", Some(&cache_dir), None, &[])
                .expect("entry_b 仍命中缓存");
        assert!(!third_a.cache_hit);
        assert!(third_b.cache_hit);
        assert_ne!(third_a.compiled.spv_words, first_a.compiled.spv_words);

        let bad_cache = cache_file_path(&cache_dir, "entry_b");
        let mut corrupted = std::fs::read(&bad_cache).unwrap();
        let last = corrupted.len() - 1;
        corrupted[last] ^= 0xFF;
        std::fs::write(&bad_cache, &corrupted).unwrap();
        let recovered_b =
            load_or_compile_entry(&entry_b, &common_dir, "entry_b", Some(&cache_dir), None, &[])
                .expect("坏缓存自动回退重编");
        assert!(!recovered_b.cache_hit);
        assert_eq!(recovered_b.compiled, first_b.compiled);
        let rehit_b =
            load_or_compile_entry(&entry_b, &common_dir, "entry_b", Some(&cache_dir), None, &[])
                .expect("修复后再次命中缓存");
        assert!(rehit_b.cache_hit);

        assert_ne!(
            compute_cache_key("entry_a", "abc", false, &[]),
            compute_cache_key("entry_a", "abc", true, &[])
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
