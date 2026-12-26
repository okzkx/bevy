//! 着色器目录扫描与 `// #import <name>` 公共片段递归展开。

use std::path::{Path, PathBuf};

use crate::error::ShaderCompileError;

/// 公共片段导入指令（独占一行，允许前导空白）。
pub const IMPORT_DIRECTIVE: &str = "// #import ";

/// 扫描到的单个入口着色器文件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShaderEntryFile {
    /// 文件名去掉 `.wgsl` 后的全局唯一标识（如 `present_tonemap`）。
    pub stem: String,
    /// 磁盘完整或相对路径。
    pub path: PathBuf,
}

/// 入口着色器展开全部 `// #import` 后的产物。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpandedShader {
    /// 展开后的完整 WGSL 源码。
    pub source: String,
    /// 直接与间接引用的公共片段名列表（按展开完成顺序去重，不含 `.wgsl`）。
    pub imports: Vec<String>,
}

/// 递归扫描 `shaders_dir` 下的所有入口 `.wgsl` 文件（跳过 `shaders_dir/common/`），
/// 按路径排序并拦截跨分类目录重名的 stem。
pub fn discover_shader_entries(shaders_dir: &Path) -> Result<Vec<ShaderEntryFile>, ShaderCompileError> {
    let common_dir = shaders_dir.join("common");
    let mut wgsl_paths: Vec<PathBuf> = Vec::new();
    let mut dirs = vec![shaders_dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let read_dir = std::fs::read_dir(&dir).map_err(|source| ShaderCompileError::Io {
            path: dir.clone(),
            source,
        })?;
        for entry in read_dir {
            let path = entry
                .map_err(|source| ShaderCompileError::Io {
                    path: dir.clone(),
                    source,
                })?
                .path();
            if path.is_dir() {
                if path != common_dir {
                    dirs.push(path);
                }
            } else if path.extension().is_some_and(|ext| ext == "wgsl") {
                wgsl_paths.push(path);
            }
        }
    }
    wgsl_paths.sort();
    if wgsl_paths.is_empty() {
        return Err(ShaderCompileError::EmptyShaderDir {
            dir: shaders_dir.to_path_buf(),
        });
    }
    let mut out: Vec<ShaderEntryFile> = Vec::with_capacity(wgsl_paths.len());
    for path in wgsl_paths {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Some(prev) = out.iter().find(|item| item.stem == stem) {
            return Err(ShaderCompileError::DuplicateEntryStem {
                stem,
                first: prev.path.clone(),
                second: path,
            });
        }
        out.push(ShaderEntryFile { stem, path });
    }
    Ok(out)
}

/// 判定 `// #import <name>` 中的片段相对路径是否合法：
/// 由 1 个或多个 `/` 分隔的非空路径段组成，每段只允许 `[A-Za-z0-9_]`（拒绝 `..`、`\`、首尾 `/` 与空段）。
#[must_use]
pub fn is_valid_import_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .split('/')
            .all(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

/// 把合法的公共片段名（如 `post/tonemap_shared` 或 `frame`）拼成 `common_dir` 下的磁盘路径。
#[must_use]
pub fn common_fragment_path(common_dir: &Path, name: &str) -> PathBuf {
    let mut path = common_dir.to_path_buf();
    let mut segments = name.split('/').peekable();
    while let Some(seg) = segments.next() {
        if segments.peek().is_none() {
            path.push(format!("{seg}.wgsl"));
        } else {
            path.push(seg);
        }
    }
    path
}

/// 展开入口模块的 `// #import <name>`（支持 `common/` 下子目录路径、递归展开、同入口去重、循环引用报错），
/// 同时返回该入口依赖的全部公共片段名（使用 `/` 分隔、不含 `.wgsl`）。
pub fn expand_imports(entry: &Path, common_dir: &Path) -> Result<ExpandedShader, ShaderCompileError> {
    let mut source = String::new();
    let mut done: Vec<String> = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    expand_into(entry, common_dir, &mut source, &mut done, &mut stack)?;
    Ok(ExpandedShader {
        source,
        imports: done,
    })
}

fn expand_into(
    path: &Path,
    common_dir: &Path,
    out: &mut String,
    done: &mut Vec<String>,
    stack: &mut Vec<String>,
) -> Result<(), ShaderCompileError> {
    let raw_source = std::fs::read_to_string(path).map_err(|source| ShaderCompileError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    // 兼容 Windows 编辑器可能带入的 UTF-8 BOM，避免首行 `// #import` 被当普通注释静默跳过
    let source = raw_source.strip_prefix('\u{feff}').unwrap_or(&raw_source);
    for line in source.lines() {
        let Some(name) = line.trim_start().strip_prefix(IMPORT_DIRECTIVE) else {
            out.push_str(line);
            out.push('\n');
            continue;
        };
        let name = name.trim();
        if !is_valid_import_name(name) {
            return Err(ShaderCompileError::InvalidImportName {
                file: path.to_path_buf(),
                name: name.to_owned(),
            });
        }
        if stack.iter().any(|n| n == name) {
            return Err(ShaderCompileError::CyclicImport {
                file: path.to_path_buf(),
                chain: format!("{} -> {name}", stack.join(" -> ")),
            });
        }
        if done.iter().any(|n| n == name) {
            continue;
        }
        let fragment = common_fragment_path(common_dir, name);
        if !fragment.is_file() {
            return Err(ShaderCompileError::MissingImport {
                file: path.to_path_buf(),
                fragment,
            });
        }
        stack.push(name.to_owned());
        out.push_str(&format!("// ---- #import {name} begin\n"));
        expand_into(&fragment, common_dir, out, done, stack)?;
        out.push_str(&format!("// ---- #import {name} end\n"));
        stack.pop();
        done.push(name.to_owned());
    }
    Ok(())
}
