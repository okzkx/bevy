//! 着色器构建管线：直接调用共享的 `ash_shader_compiler`（与运行期热重载同源）——
//! 扫描 `shaders/` 下的入口模块（跳过 `shaders/common/`）→ 展开 `// #import <name>` →
//! naga 30.0.1 编译、跨端结构体布局守卫与 ABI 反射 → `spirv-val` 校验与按需补丁 →
//! 写出 `OUT_DIR/<stem>.spv` 与静态兜底表 `OUT_DIR/shader_abi.rs`。
//!
//! 构建脚本里 panic/expect/assert 就是报构建错误的方式，运行期错误处理规范的 panic 禁令不适用。

use std::path::{Path, PathBuf};

use ash_shader_compiler::{
    check_all_gates_hit, common_fragment_path, compile_wgsl, discover_shader_entries,
    emit_shader_abi_rust, expand_imports, locate_spirv_val, words_to_bytes, PatchOutcome,
    HOST_LAYOUT_GATE,
};

fn main() {
    let shaders_dir = Path::new("shaders");
    let common_dir = shaders_dir.join("common");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("cargo 提供 OUT_DIR"));
    // 目录级 rerun-if-changed 覆盖增删（含 common/），逐文件声明保留内容变更精确触发。
    println!("cargo:rerun-if-changed={}", shaders_dir.display());
    println!("cargo:rerun-if-env-changed=VULKAN_SDK");

    let entries = discover_shader_entries(shaders_dir)
        .unwrap_or_else(|e| panic!("扫描着色器入口失败: {e}"));
    let val_exe = locate_spirv_val();
    if val_exe.is_none() {
        println!("cargo:warning=未找到 spirv-val（VULKAN_SDK 未设且默认路径不存在）——shader 构建降级为无条件补丁，合法证据只剩运行期验证层");
    }

    let mut abi_table = String::new();
    let mut abi_names: Vec<String> = Vec::with_capacity(entries.len());
    let mut gate_hits = vec![false; HOST_LAYOUT_GATE.len()];

    for entry in &entries {
        println!("cargo:rerun-if-changed={}", entry.path.display());
        let expanded = expand_imports(&entry.path, &common_dir)
            .unwrap_or_else(|e| panic!("[{}] 展开公共片段失败: {e}", entry.stem));
        for fragment_name in &expanded.imports {
            let fragment_path = common_fragment_path(&common_dir, fragment_name);
            println!("cargo:rerun-if-changed={}", fragment_path.display());
        }
        let expanded_path = out_dir.join(format!("{}.expanded.wgsl", entry.stem));
        write_file(&expanded_path, &expanded.source);
        let display_name = expanded_path.display().to_string();
        let compiled = compile_wgsl(
            &expanded.source,
            &display_name,
            &entry.stem,
            val_exe.as_deref(),
            Some(&mut gate_hits),
        )
        .unwrap_or_else(|e| panic!("着色器编译失败（行列号对应展开文件 {display_name}）:\n{e}"));
        match compiled.patch {
            PatchOutcome::NativePassed => {
                eprintln!("[{}] spirv-val 原生输出通过（零补丁）", entry.stem);
            }
            PatchOutcome::PatchedAndPassed => {
                eprintln!("[{}] 补丁后通过 spirv-val", entry.stem);
            }
            PatchOutcome::UnconditionalPatchWithoutValidator => {}
        }
        write_file(
            &out_dir.join(format!("{}.spv", entry.stem)),
            words_to_bytes(&compiled.spv_words),
        );
        abi_table.push_str(&emit_shader_abi_rust(&compiled.abi));
        abi_names.push(entry.stem.to_uppercase());
    }

    check_all_gates_hit(&gate_hits).unwrap_or_else(|e| panic!("{e}"));
    abi_table.push_str("pub(crate) static ALL: &[&Shader] = &[");
    for name in &abi_names {
        abi_table.push_str(&format!("&{name}, "));
    }
    abi_table.push_str("];\n");
    write_file(&out_dir.join("shader_abi.rs"), abi_table);

    // 坑：MSVC 默认主线程栈 1MB 不够 init 链（Context::new 的 ash 枚举 + InitChain）的
    // 栈深，会稳定栈溢出，主线程栈保留提到 16MB（Rust 子线程默认 2MB 不受影响）。
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg=/STACK:16777216");
    }
}

fn write_file(path: &Path, contents: impl AsRef<[u8]>) {
    std::fs::write(path, contents).unwrap_or_else(|e| panic!("写 {path:?} 失败: {e}"));
}
