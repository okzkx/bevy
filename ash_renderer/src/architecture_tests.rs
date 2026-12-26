//! 全仓 9 包分层架构与「基础 → 特性 → 扩展」三层红线自动体检测试（零运行期开销，随 `cargo test` 执行）。
//!
//! 守卫项：
//! 1. 9 包工作区 Cargo 依赖图（DAG）与开发符号档位守卫（编译期硬隔离六层单向依赖、平级并行与 `ash_scene` 零渲染包耦合）；
//! 2. 非 Vulkan 包（`ash_common`、`ash_scene`、`ash_overlay`、`ash_remote` 与 `main.rs`）零 `ash` 依赖且源码零 `ash::` / `vk::` 符号；
//! 3. `ash_render_core` 内部子层（`core ← resident/stats ← feature_pass`）单向无环，且基础/特性包源码零 `ash_render_extensions` 反向引用；
//! 4. 各功能包控制面命名口径统一（包内 `pub mod port;`，包根重导出 `port as <feature>_port`，顶层门面同步暴露）；
//! 5. 双轨文件体量基线：全仓基础/特性/宿主严格执行 700 行上限且零豁免，扩展层 `ash_render_extensions` 显式豁免行数限制；
//! 6. 三层独立通道硬红线：基础直管清单仅含 6 基础 + 2 调试壳（零特性残留），全部 5 个核心特性包声明 `FeatureTier::Feature` 并按依赖序注册入 `RenderFeatureHost`，基础/主干/视图/工具面板零硬编码引用具体特性类型。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const RENDER_CORE_SUBS: &[&str] = &["error", "core", "resident", "stats", "feature_pass"];

/// 双轨体量守卫：基础/特性/宿主常规生产文件单文件行数红线。
const CORE_FILE_LINE_LIMIT: usize = 700;

/// 超 700 行单文件体量豁免表（当前为空，核心生产文件统一执行 700 行上限）。
const GRANDFATHERED_HOTSPOT_LIMITS: &[(&str, usize)] = &[];

fn src_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn crates_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("crates")
}

fn all_workspace_crate_src_roots() -> Vec<(String, PathBuf)> {
    let mut out = vec![("ash_renderer".to_owned(), src_root())];
    let crates_dir = crates_root();
    if let Ok(entries) = fs::read_dir(&crates_dir) {
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && p.join("src").is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
                out.push((name.to_owned(), dir.join("src")));
            }
        }
    }
    out
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn rel_posix(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// 剥离 Rust 源码中的注释（`//`、`/* ... */` 含嵌套）与字符串/字符字面量，
/// 保留换行以维持准确行号，防止注释或日志文案引发误报。
fn strip_comments_and_strings(src: &str) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;

    while i < len {
        // 行注释 //
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // 块注释 /* ... */（支持嵌套）
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            i += 2;
            while i < len && depth > 0 {
                if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            continue;
        }
        // 原始字符串 r"..." / r#"..."# / br#"..."# / cr#"..."#
        let is_raw_start = (bytes[i] == b'r'
            && (i == 0 || !is_ident_char(bytes[i - 1]))
            && raw_string_hashes(bytes, i + 1).is_some())
            || ((bytes[i] == b'b' || bytes[i] == b'c')
                && i + 1 < len
                && bytes[i + 1] == b'r'
                && (i == 0 || !is_ident_char(bytes[i - 1]))
                && raw_string_hashes(bytes, i + 2).is_some());
        if is_raw_start {
            let r_pos = if bytes[i] == b'r' { i } else { i + 1 };
            let hashes = raw_string_hashes(bytes, r_pos + 1).unwrap_or(0);
            i = r_pos + 1 + hashes + 1; // 跳过 `r###"`
            out.push(' ');
            while i < len {
                if bytes[i] == b'"' && has_n_hashes(bytes, i + 1, hashes) {
                    i += 1 + hashes;
                    break;
                }
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            continue;
        }
        // 普通字符串 "..." / b"..." / c"..."
        if bytes[i] == b'"' {
            i += 1;
            out.push(' ');
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    if bytes[i + 1] == b'\n' {
                        out.push('\n');
                    }
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            continue;
        }
        // 字符字面量 `'a'` / `'\''`（注意避免误吞生命周期 `'a`）
        if bytes[i] == b'\''
            && let Some(end) = match_char_literal(bytes, i)
        {
            out.push(' ');
            i = end;
            continue;
        }
        // 常规源码字节（按 UTF-8 字符推进以支持中文标识符/注释外字符）
        if let Some(ch) = src[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn raw_string_hashes(bytes: &[u8], mut i: usize) -> Option<usize> {
    let mut hashes = 0;
    while i < bytes.len() && bytes[i] == b'#' {
        hashes += 1;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'"' {
        Some(hashes)
    } else {
        None
    }
}

fn has_n_hashes(bytes: &[u8], start: usize, n: usize) -> bool {
    start + n <= bytes.len() && bytes[start..start + n].iter().all(|&b| b == b'#')
}

fn match_char_literal(bytes: &[u8], start: usize) -> Option<usize> {
    let i = start + 1;
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'\\' {
        // 转义字符：找闭合单引号（上限 10 字节覆盖 \u{...}）
        let max_end = (i + 12).min(bytes.len());
        for (j, &b) in bytes.iter().enumerate().take(max_end).skip(i + 2) {
            if b == b'\'' {
                return Some(j + 1);
            }
            if b == b'\n' {
                return None;
            }
        }
        None
    } else if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
        Some(i + 2)
    } else {
        None
    }
}

/// 递归展开全部 `crate::...` 路径树（支持任意层嵌套的 `crate::{ a::b, c::{d, e::f} }`），
/// 返回 `(行号, 路径段列表)`，其中段列表不含最前面的 `crate`。
fn extract_crate_paths(cleaned: &str) -> Vec<(usize, Vec<String>)> {
    let bytes = cleaned.as_bytes();
    let needle = "crate::";
    let mut results = Vec::new();
    let mut search_from = 0usize;

    while let Some(rel_pos) = cleaned[search_from..].find(needle) {
        let pos = search_from + rel_pos;
        search_from = pos + needle.len();
        // 避免匹配 `foo_crate::` 之类的后缀
        if pos > 0 && is_ident_char(bytes[pos - 1]) {
            continue;
        }
        let lineno = cleaned[..pos].bytes().filter(|&b| b == b'\n').count() + 1;
        let tail = &cleaned[pos + needle.len()..];
        let mut prefix = Vec::new();
        expand_path_tree(tail, lineno, &mut prefix, &mut results);
    }
    results
}

fn expand_path_tree(
    s: &str,
    lineno: usize,
    prefix: &mut Vec<String>,
    out: &mut Vec<(usize, Vec<String>)>,
) {
    let trimmed = s.trim_start();
    if trimmed.is_empty() {
        return;
    }
    if let Some(rest) = trimmed.strip_prefix('{') {
        let mut depth = 1usize;
        let mut end = rest.len();
        for (idx, ch) in rest.char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = idx;
                        break;
                    }
                }
                _ => {}
            }
        }
        for item in split_top_level_commas(&rest[..end]) {
            expand_path_tree(item, lineno, prefix, out);
        }
        return;
    }
    let Some(ident) = leading_ident(trimmed) else {
        return;
    };
    let after_ident = trimmed[ident.len()..].trim_start();
    if ident == "self" {
        if !prefix.is_empty() {
            out.push((lineno, prefix.clone()));
        }
        return;
    }
    prefix.push(ident.to_string());
    if let Some(rest) = after_ident.strip_prefix("::") {
        expand_path_tree(rest, lineno, prefix, out);
    } else {
        out.push((lineno, prefix.clone()));
    }
    prefix.pop();
}

/// 按前缀路径段筛选（`&[]` = 取 `crate::` 首段，`&["render"]` = 取 `crate::render::` 后首段）。
fn extract_prefixed_heads(cleaned: &str, prefix_segments: &[&str]) -> Vec<(usize, String)> {
    extract_crate_paths(cleaned)
        .into_iter()
        .filter_map(|(lineno, segs)| {
            if segs.len() > prefix_segments.len()
                && prefix_segments
                    .iter()
                    .enumerate()
                    .all(|(i, p)| segs[i] == *p)
            {
                Some((lineno, segs[prefix_segments.len()].clone()))
            } else {
                None
            }
        })
        .collect()
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < s.len() {
        parts.push(&s[start..]);
    }
    parts
}

fn leading_ident(s: &str) -> Option<&str> {
    let end = s
        .bytes()
        .take_while(|&b| is_ident_char(b))
        .count();
    if end == 0 {
        None
    } else {
        Some(&s[..end])
    }
}

fn contains_token_prefix(cleaned: &str, prefix: &str) -> Option<usize> {
    let bytes = cleaned.as_bytes();
    let mut from = 0;
    while let Some(rel) = cleaned[from..].find(prefix) {
        let pos = from + rel;
        from = pos + prefix.len();
        if pos > 0 && is_ident_char(bytes[pos - 1]) {
            continue;
        }
        let lineno = cleaned[..pos].bytes().filter(|&b| b == b'\n').count() + 1;
        return Some(lineno);
    }
    None
}

/// 剥离 TOML 行尾注释（跳过字符串字面量内部的 `#`）。
fn strip_toml_comment(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else if b == b'"' {
            in_double = true;
        } else if b == b'\'' {
            in_single = true;
        } else if b == b'#' {
            return &raw[..i];
        }
    }
    raw
}

/// 从 TOML 片段中提取 `package = "..."` 的真实包名（识别依赖别名绕过）。
fn extract_inline_package_name(rhs: &str) -> Option<String> {
    let bytes = rhs.as_bytes();
    let mut from = 0;
    while let Some(rel) = rhs[from..].find("package") {
        let pos = from + rel;
        from = pos + "package".len();
        if pos > 0 && is_ident_char(bytes[pos - 1]) {
            continue;
        }
        let rest = rhs[from..].trim_start();
        let Some(after_eq) = rest.strip_prefix('=') else {
            continue;
        };
        let val = after_eq.trim_start();
        if let Some(quoted) = val.strip_prefix('"')
            && let Some(end) = quoted.find('"')
        {
            return Some(quoted[..end].to_owned());
        }
    }
    None
}

/// 更新行内 `{...}` / `[...]` 嵌套深度（跳过引号内容），防止多行内联表键被误判为依赖名。
fn update_toml_nesting(line: &str, depth: &mut i32) {
    let bytes = line.as_bytes();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for &b in bytes {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'{' | b'[' => *depth += 1,
                b'}' | b']' => *depth = (*depth - 1).max(0),
                _ => {}
            }
        }
    }
}

/// 解析 TOML 节头，区分 `[dependencies]`/`[target.*.dependencies]` 表与 `*.dependencies.<pkg>` 子表。
enum DepSection {
    None,
    Table,
    Subtable(String),
}

fn classify_dep_section(header: &str) -> DepSection {
    let inner = header.trim_start_matches('[').trim_end_matches(']').trim();
    if inner == "dependencies" {
        return DepSection::Table;
    }
    if let Some(pkg) = inner.strip_prefix("dependencies.") {
        let pkg = pkg.trim().trim_matches('"');
        if !pkg.is_empty() && !pkg.contains('.') {
            return DepSection::Subtable(pkg.to_owned());
        }
    }
    if inner.starts_with("target.") {
        if inner.ends_with(".dependencies") {
            return DepSection::Table;
        }
        if let Some((_, tail)) = inner.rsplit_once(".dependencies.") {
            let pkg = tail.trim().trim_matches('"');
            if !pkg.is_empty() && !pkg.contains('.') {
                return DepSection::Subtable(pkg.to_owned());
            }
        }
    }
    DepSection::None
}

/// 提取 `Cargo.toml` 中所有运行期依赖包名（覆盖 `[dependencies]`、`[dependencies.<pkg>]`、
/// `[target.*.dependencies]` 及其子表，并解析 `package = "..."` 别名）。
fn parse_cargo_direct_dependencies(toml_src: &str) -> BTreeSet<String> {
    let mut deps = BTreeSet::new();
    let mut section = DepSection::None;
    let mut subtable_pkg: Option<String> = None;
    let mut subtable_alias_pkg: Option<String> = None;
    let mut nesting = 0i32;
    let mut active_entry_key: Option<String> = None;
    let mut active_entry_buf = String::new();

    let flush_subtable = |sub: &mut Option<String>,
                          alias: &mut Option<String>,
                          out: &mut BTreeSet<String>| {
        if let Some(name) = alias.take().or_else(|| sub.take()) {
            out.insert(name);
        }
        *sub = None;
    };
    let flush_entry = |key: &mut Option<String>, buf: &mut String, out: &mut BTreeSet<String>| {
        if let Some(k) = key.take() {
            let real = extract_inline_package_name(buf).unwrap_or(k);
            out.insert(real);
            buf.clear();
        }
    };

    for raw_line in toml_src.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if nesting == 0 && line.starts_with('[') && line.ends_with(']') {
            flush_entry(&mut active_entry_key, &mut active_entry_buf, &mut deps);
            flush_subtable(&mut subtable_pkg, &mut subtable_alias_pkg, &mut deps);
            section = classify_dep_section(line);
            if let DepSection::Subtable(ref pkg) = section {
                subtable_pkg = Some(pkg.clone());
            }
            continue;
        }
        match section {
            DepSection::None => {}
            DepSection::Subtable(_) => {
                if nesting == 0
                    && let Some(real) = extract_inline_package_name(line)
                {
                    subtable_alias_pkg = Some(real);
                }
                update_toml_nesting(line, &mut nesting);
            }
            DepSection::Table => {
                if nesting == 0 {
                    flush_entry(&mut active_entry_key, &mut active_entry_buf, &mut deps);
                    if let Some((key, rhs)) = line.split_once('=') {
                        let name = key.trim().trim_matches('"');
                        if !name.is_empty() {
                            active_entry_key = Some(name.to_owned());
                            active_entry_buf.clear();
                            active_entry_buf.push_str(rhs);
                        }
                    }
                } else {
                    active_entry_buf.push(' ');
                    active_entry_buf.push_str(line);
                }
                update_toml_nesting(line, &mut nesting);
                if nesting == 0 {
                    flush_entry(&mut active_entry_key, &mut active_entry_buf, &mut deps);
                }
            }
        }
    }
    flush_entry(&mut active_entry_key, &mut active_entry_buf, &mut deps);
    flush_subtable(&mut subtable_pkg, &mut subtable_alias_pkg, &mut deps);
    deps
}

/// 校验 `[features]` 中 `default` 未启用官方渲染特性，且 `bevy` 依赖关闭默认特性并禁混入重型渲染特性。
fn check_bevy_default_features_clean(
    crate_name: &str,
    toml_src: &str,
    violations: &mut Vec<String>,
) {
    let mut section = String::new();
    let mut nesting = 0i32;
    let mut bevy_block = String::new();
    let mut in_bevy = false;
    let mut default_feat_block = String::new();
    let mut in_default_feat = false;

    for raw_line in toml_src.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if nesting == 0 && line.starts_with('[') && line.ends_with(']') {
            section = line.to_owned();
            in_bevy = section == "[dependencies.bevy]";
            in_default_feat = false;
            continue;
        }
        if section == "[features]" {
            if nesting == 0
                && let Some((k, rhs)) = line.split_once('=')
                && k.trim() == "default"
            {
                in_default_feat = true;
                default_feat_block.push_str(rhs);
            } else if in_default_feat {
                default_feat_block.push(' ');
                default_feat_block.push_str(line);
            }
            update_toml_nesting(line, &mut nesting);
            if nesting == 0 {
                in_default_feat = false;
            }
            continue;
        }
        if section == "[dependencies]" {
            if nesting == 0
                && let Some((k, rhs)) = line.split_once('=')
                && k.trim().trim_matches('"') == "bevy"
            {
                in_bevy = true;
                bevy_block.push_str(rhs);
            } else if in_bevy {
                bevy_block.push(' ');
                bevy_block.push_str(line);
            }
            update_toml_nesting(line, &mut nesting);
            if nesting == 0 {
                in_bevy = false;
            }
        } else if section == "[dependencies.bevy]" {
            bevy_block.push(' ');
            bevy_block.push_str(line);
            update_toml_nesting(line, &mut nesting);
        }
    }

    for forbidden in ["\"bevy_render\"", "\"bevy_pbr\"", "\"3d\"", "\"official-reference\""] {
        if default_feat_block.contains(forbidden) {
            violations.push(format!(
                "{crate_name}/Cargo.toml `[features] default` 禁止默认启用 {forbidden}"
            ));
        }
    }
    if !bevy_block.is_empty() {
        let disables_default = bevy_block.contains("default-features = false")
            || bevy_block.contains("default-features=false")
            || bevy_block.contains("default_features = false")
            || bevy_block.contains("default_features=false");
        if !disables_default {
            violations.push(format!(
                "{crate_name}/Cargo.toml 的 `bevy` 依赖必须声明 `default-features = false`"
            ));
        }
        for forbidden in ["\"bevy_render\"", "\"bevy_pbr\"", "\"3d\""] {
            if bevy_block.contains(forbidden) {
                violations.push(format!(
                    "{crate_name}/Cargo.toml 的 `bevy` 默认 features 禁止包含 {forbidden}"
                ));
            }
        }
    }
}

#[test]
fn six_layer_dependency_dag_is_strictly_acyclic() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .expect("ash_renderer 应位于仓库工作区根目录下");
    let crates = crates_root();

    // 9 包分层白名单：每包只允许依赖下层与支撑工具包，禁止跨层/同层耦合
    let allowed_ash_deps: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::from([
        ("ash_common", BTreeSet::from(["ash_macros"])),
        (
            "ash_render_core",
            BTreeSet::from(["ash_common", "ash_shader_compiler"]),
        ),
        (
            "ash_render_base",
            BTreeSet::from(["ash_common", "ash_render_core"]),
        ),
        (
            "ash_render_features",
            BTreeSet::from(["ash_common", "ash_render_core"]),
        ),
        (
            "ash_render_extensions",
            BTreeSet::from(["ash_common", "ash_render_core"]),
        ),
        (
            "ash_scene",
            BTreeSet::from(["ash_common", "ash_render_core", "ash_macros"]),
        ),
        (
            "ash_overlay",
            BTreeSet::from([
                "ash_common",
                "ash_render_core",
                "ash_render_base",
                "ash_scene",
                "ash_macros",
            ]),
        ),
        (
            "ash_remote",
            BTreeSet::from([
                "ash_common",
                "ash_render_core",
                "ash_render_base",
                "ash_render_features",
                "ash_scene",
                "ash_macros",
            ]),
        ),
        (
            "ash_renderer",
            BTreeSet::from([
                "ash_common",
                "ash_render_core",
                "ash_render_base",
                "ash_render_features",
                "ash_render_extensions",
                "ash_scene",
                "ash_overlay",
                "ash_remote",
                "ash_macros",
                "ash_shader_compiler",
            ]),
        ),
    ]);

    let mut violations = Vec::new();
    for (&crate_name, allowed_targets) in &allowed_ash_deps {
        let toml_path = if crate_name == "ash_renderer" {
            manifest_dir.join("Cargo.toml")
        } else {
            crates.join(crate_name).join("Cargo.toml")
        };
        let toml_src = fs::read_to_string(&toml_path)
            .unwrap_or_else(|e| panic!("读取 {crate_name} Cargo.toml 失败: {e}"));
        let deps = parse_cargo_direct_dependencies(&toml_src);
        check_bevy_default_features_clean(crate_name, &toml_src, &mut violations);
        for dep in &deps {
            if dep.starts_with("ash_") && !allowed_targets.contains(dep.as_str()) {
                violations.push(format!("{crate_name}/Cargo.toml 禁止依赖 `{dep}`"));
            }
            if matches!(dep.as_str(), "bevy_render" | "bevy_pbr" | "wgpu") {
                violations.push(format!(
                    "{crate_name}/Cargo.toml 默认依赖禁止引入重型渲染包 `{dep}`"
                ));
            }
        }
    }

    // 核对根 Cargo.toml 工作区成员与开发符号分级档位覆盖全部 9 个自研业务包
    let root_toml =
        fs::read_to_string(workspace_root.join("Cargo.toml")).expect("读取根 Cargo.toml 失败");
    for &crate_name in allowed_ash_deps.keys() {
        if crate_name != "ash_renderer" {
            let member = format!("\"ash_renderer/crates/{crate_name}\"");
            if !root_toml.contains(&member) {
                violations.push(format!("根 Cargo.toml workspace.members 缺少 {member}"));
            }
        }
        let dev_prof = format!("[profile.dev.package.{crate_name}]");
        if !root_toml.contains(&dev_prof) {
            violations.push(format!("根 Cargo.toml 缺少开发行号表档位 {dev_prof}"));
        }
        let full_prof = format!("[profile.dev-full-debug.package.{crate_name}]");
        if !root_toml.contains(&full_prof) {
            violations.push(format!("根 Cargo.toml 缺少完整调试档位 {full_prof}"));
        }
    }

    // 核对 ash_renderer/src/driver 仍不反向引用 remote（含 crate::remote 与外部包 ash_remote::）
    let mut driver_files = Vec::new();
    collect_rs_files(&src_root().join("driver"), &mut driver_files);
    for file in driver_files {
        let rel = rel_posix(&file, &src_root());
        let raw = fs::read_to_string(&file).expect("读取 driver 源文件失败");
        let cleaned = strip_comments_and_strings(&raw);
        for (lineno, target) in extract_prefixed_heads(&cleaned, &[]) {
            if target == "remote" {
                violations.push(format!("{rel}:{lineno} (driver 禁止反向依赖 remote)"));
            }
        }
        if let Some(lineno) = contains_token_prefix(&cleaned, "ash_remote::") {
            violations.push(format!("{rel}:{lineno} (driver 禁止直接引用 ash_remote::)"));
        }
    }

    assert!(
        violations.is_empty(),
        "9 包分层 Cargo 依赖图或开发符号档位校验失败：\n{}",
        violations.join("\n")
    );
}

#[test]
fn non_vulkan_layers_contain_no_ash_or_vk_symbols() {
    let crates = crates_root();
    let mut violations = Vec::new();

    // 1. 四个非 Vulkan 工作区包的 Cargo.toml 严禁直接依赖 `ash`
    let non_vulkan_crates = ["ash_common", "ash_scene", "ash_overlay", "ash_remote"];
    for crate_name in non_vulkan_crates {
        let toml_path = crates.join(crate_name).join("Cargo.toml");
        let toml_src = fs::read_to_string(&toml_path)
            .unwrap_or_else(|e| panic!("读取 {crate_name}/Cargo.toml 失败: {e}"));
        let deps = parse_cargo_direct_dependencies(&toml_src);
        if deps.contains("ash") {
            violations.push(format!(
                "{crate_name}/Cargo.toml 为非 Vulkan 包，严禁直接依赖 `ash`"
            ));
        }

        let src_dir = crates.join(crate_name).join("src");
        let mut files = Vec::new();
        collect_rs_files(&src_dir, &mut files);
        for file in files {
            let rel = format!("{crate_name}/{}", rel_posix(&file, &src_dir));
            let raw = fs::read_to_string(&file).expect("读取源文件失败");
            let cleaned = strip_comments_and_strings(&raw);
            for forbidden in ["ash::", "vk::"] {
                if let Some(lineno) = contains_token_prefix(&cleaned, forbidden) {
                    violations.push(format!("{rel}:{lineno} 出现底层 Vulkan 符号 `{forbidden}`"));
                }
            }
        }
    }

    // 2. 宿主入口 main.rs 同样严禁出现 ash:: / vk::
    let main_rs = src_root().join("main.rs");
    let raw = fs::read_to_string(&main_rs).expect("读取 main.rs 失败");
    let cleaned = strip_comments_and_strings(&raw);
    for forbidden in ["ash::", "vk::"] {
        if let Some(lineno) = contains_token_prefix(&cleaned, forbidden) {
            violations.push(format!(
                "ash_renderer/main.rs:{lineno} 出现底层 Vulkan 符号 `{forbidden}`"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "非 Vulkan 包（ash_common/ash_scene/ash_overlay/ash_remote/main.rs）不得直接依赖或引用 ash/vk：\n{}",
        violations.join("\n")
    );
}

#[test]
fn render_submodules_never_loop_back_through_render_facade() {
    let core_src = crates_root().join("ash_render_core/src");
    let mut files = Vec::new();
    collect_rs_files(&core_src, &mut files);

    let mut violations = Vec::new();
    for file in files {
        let rel = rel_posix(&file, &core_src);
        if rel == "lib.rs" {
            continue;
        }
        let raw = fs::read_to_string(&file).expect("读取源文件失败");
        let cleaned = strip_comments_and_strings(&raw);
        for (lineno, head) in extract_prefixed_heads(&cleaned, &[]) {
            if !RENDER_CORE_SUBS.contains(&head.as_str()) {
                violations.push(format!(
                    "ash_render_core/{rel}:{lineno} 通过包根门面回环引用 `crate::{head}`，应改为直接子路径"
                ));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "ash_render_core 内部子模块禁止回环走 lib.rs 门面：\n{}",
        violations.join("\n")
    );
}

#[test]
fn render_internal_sublayers_and_base_features_never_depend_on_extensions() {
    let crates = crates_root();
    let mut violations = Vec::new();

    // 1. ash_render_core 内部子层严格单向：error/core ← resident/stats ← feature_pass
    let core_src = crates.join("ash_render_core/src");
    let mut core_files = Vec::new();
    collect_rs_files(&core_src, &mut core_files);
    for file in core_files {
        let rel = rel_posix(&file, &core_src);
        if rel == "lib.rs" || rel == "error.rs" {
            continue;
        }
        let sub = rel.split('/').next().unwrap_or("");
        let raw = fs::read_to_string(&file).expect("读取 ash_render_core 源文件失败");
        let cleaned = strip_comments_and_strings(&raw);
        for (lineno, target) in extract_prefixed_heads(&cleaned, &[]) {
            if target == sub || target == "error" {
                continue;
            }
            match sub {
                "core" => {
                    violations.push(format!(
                        "ash_render_core/{rel}:{lineno} `core` 禁止向上依赖 `crate::{target}`"
                    ));
                }
                "resident" | "stats" if target != "core" => {
                    violations.push(format!(
                        "ash_render_core/{rel}:{lineno} `{sub}` 只能依赖 `core`，禁止依赖 `crate::{target}`"
                    ));
                }
                "feature_pass" if !matches!(target.as_str(), "core" | "resident" | "stats") => {
                    violations.push(format!(
                        "ash_render_core/{rel}:{lineno} `feature_pass` 只能依赖 `core`/`resident`/`stats`，禁止依赖 `crate::{target}`"
                    ));
                }
                _ => {}
            }
        }
    }

    // 2. 底座、基础、特性、场景、界面、远程包源码内严禁出现任何 `ash_render_extensions::` 引用
    for crate_name in [
        "ash_common",
        "ash_render_core",
        "ash_render_base",
        "ash_render_features",
        "ash_scene",
        "ash_overlay",
        "ash_remote",
    ] {
        let src_dir = crates.join(crate_name).join("src");
        let mut files = Vec::new();
        collect_rs_files(&src_dir, &mut files);
        for file in files {
            let rel = format!("{crate_name}/{}", rel_posix(&file, &src_dir));
            let raw = fs::read_to_string(&file).expect("读取源文件失败");
            let cleaned = strip_comments_and_strings(&raw);
            if let Some(lineno) = contains_token_prefix(&cleaned, "ash_render_extensions::") {
                violations.push(format!(
                    "{rel}:{lineno} 禁止反向依赖扩展层 `ash_render_extensions`"
                ));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "render 内部子层依赖或「基础/特性禁止反向依赖扩展层」红线违规：\n{}",
        violations.join("\n")
    );
}

#[test]
fn all_render_pass_ports_follow_uniform_module_naming() {
    let root = src_root();
    let crates = crates_root();
    let render_mod_raw =
        fs::read_to_string(root.join("render/mod.rs")).expect("读取 render/mod.rs 失败");
    let render_mod = strip_comments_and_strings(&render_mod_raw);
    let pass_roots = [
        ("ash_render_base", crates.join("ash_render_base/src")),
        ("ash_render_features", crates.join("ash_render_features/src")),
    ];

    let mut violations = Vec::new();
    for (crate_name, passes_dir) in pass_roots {
        let crate_lib_raw = fs::read_to_string(passes_dir.join("lib.rs"))
            .unwrap_or_else(|e| panic!("读取 {crate_name}/src/lib.rs 失败: {e}"));
        let crate_lib = strip_comments_and_strings(&crate_lib_raw);
        let mut dirs: Vec<PathBuf> = fs::read_dir(&passes_dir)
            .unwrap_or_else(|e| panic!("读取 {crate_name}/src 失败: {e}"))
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();

        for dir in dirs {
            let name = dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if name == "frame" {
                continue;
            }
            let mod_rs = dir.join("mod.rs");
            if !mod_rs.exists() {
                continue;
            }
            let content = fs::read_to_string(&mod_rs).expect("读取 pass mod.rs 失败");
            let cleaned = strip_comments_and_strings(&content);
            if cleaned.contains("use self::port as") {
                violations.push(format!(
                    "{crate_name}/src/{name}/mod.rs 不得在包内重导出 `port as *_port`，应统一由包根 lib.rs 重导出"
                ));
            }
            if cleaned.contains("pub mod port;") {
                let expected_alias = format!("port as {name}_port");
                if !crate_lib.contains(&expected_alias) {
                    violations.push(format!(
                        "{crate_name}/src/{name} 定义了 `pub mod port;`，但 {crate_name}/src/lib.rs 缺少 `{expected_alias}`"
                    ));
                }
                let expected_port_name = format!("{name}_port");
                if !render_mod.contains(&expected_port_name) {
                    violations.push(format!(
                        "{crate_name}/src/{name} 定义了 `pub mod port;`，但 render/mod.rs 缺少 `{expected_port_name}`"
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "功能包控制面命名口径不一致：\n{}",
        violations.join("\n")
    );
}

#[test]
fn base_and_features_file_size_guardrails_relax_for_extensions() {
    let hotspot_map: BTreeMap<&str, usize> = GRANDFATHERED_HOTSPOT_LIMITS.iter().copied().collect();
    let mut seen_hotspots = BTreeSet::new();
    let mut violations = Vec::new();

    for (crate_name, crate_src) in all_workspace_crate_src_roots() {
        // 双轨设计：扩展层（ash_render_extensions）显式放宽单文件体量限制，只守单向不污染、零泄漏、0 VUID
        if crate_name == "ash_render_extensions" {
            continue;
        }
        let mut files = Vec::new();
        collect_rs_files(&crate_src, &mut files);
        for file in files {
            let rel = format!("{crate_name}/{}", rel_posix(&file, &crate_src));
            // 纯测试文件不计入生产文件体量上限
            let file_name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if file_name == "tests.rs" || file_name.ends_with("_tests.rs") {
                continue;
            }
            let line_count = fs::read_to_string(&file)
                .expect("读取源文件失败")
                .lines()
                .count();
            if let Some(&cap) = hotspot_map.get(rel.as_str()) {
                seen_hotspots.insert(rel.clone());
                if line_count > cap {
                    violations.push(format!(
                        "{rel} 已涨至 {line_count} 行，突破既有热点棘轮上限 {cap} 行（只许拆分，不许再涨）"
                    ));
                } else if line_count <= CORE_FILE_LINE_LIMIT {
                    violations.push(format!(
                        "{rel} 已降至 {line_count} 行（≤ {CORE_FILE_LINE_LIMIT}），请将其从 GRANDFATHERED_HOTSPOT_LIMITS 移除以收紧棘轮"
                    ));
                }
            } else if line_count > CORE_FILE_LINE_LIMIT {
                violations.push(format!(
                    "{rel} 达到 {line_count} 行，超出基础/特性/宿主单文件 {CORE_FILE_LINE_LIMIT} 行基线，请按职责拆分"
                ));
            }
        }
    }

    for &(path, _) in GRANDFATHERED_HOTSPOT_LIMITS {
        if !seen_hotspots.contains(path) {
            violations.push(format!(
                "GRANDFATHERED_HOTSPOT_LIMITS 中登记的 {path} 已不存在，请清理过期项"
            ));
        }
    }

    assert!(
        GRANDFATHERED_HOTSPOT_LIMITS.is_empty(),
        "基础/特性/宿主 700 行红线已清零豁免，不得新增 GRANDFATHERED_HOTSPOT_LIMITS"
    );
    assert!(
        violations.is_empty(),
        "双轨文件体量守卫未通过：\n{}",
        violations.join("\n")
    );
}

#[test]
fn scanner_catches_multiline_imports_and_ignores_comments_and_strings() {
    let sample = r#"
        // use crate::driver::Forbidden;
        /* crate::render::effects::FogEffect; */
        const DOC: &str = "use crate::overlay::Fake; ash::vk::Format";
        use crate::{
            driver::Foo,
            render::{effects::CloudEffect, Context},
        };
    "#;
    let cleaned = strip_comments_and_strings(sample);
    let top_heads: Vec<String> = extract_prefixed_heads(&cleaned, &[])
        .into_iter()
        .map(|(_, h)| h)
        .collect();
    assert_eq!(top_heads, vec!["driver", "render", "render"]);
    let render_heads: Vec<String> = extract_prefixed_heads(&cleaned, &["render"])
        .into_iter()
        .map(|(_, h)| h)
        .collect();
    assert_eq!(render_heads, vec!["effects", "Context"]);
    assert!(contains_token_prefix(&cleaned, "ash::").is_none());
}

#[test]
fn extensions_layer_wired_for_one_line_plug_unplug_and_first_teardown() {
    let root = src_root();

    // 1. 退出拆除顺序：RenderFeatureHost（内含先拆全部扩展再拆特性）必须严格早于 SetLayouts、CoreRenderPacks 与 BaseVulkanChain 移除
    let lifecycle = fs::read_to_string(root.join("driver/vulkan_lifecycle.rs"))
        .expect("读取 vulkan_lifecycle.rs 失败");
    let lifecycle_clean = strip_comments_and_strings(&lifecycle);
    let teardown_body = lifecycle_clean
        .split("fn teardown_vulkan")
        .nth(1)
        .expect("未找到 teardown_vulkan");
    let pos_host = teardown_body
        .find("remove_resource::<RenderFeatureHost>()")
        .expect("teardown_vulkan 缺少 RenderFeatureHost 移除");
    let pos_layouts = teardown_body
        .find("remove_resource::<SetLayouts>()")
        .expect("teardown_vulkan 缺少 SetLayouts 移除");
    let pos_packs = teardown_body
        .find("CoreRenderPacks::remove_all")
        .expect("teardown_vulkan 缺少 CoreRenderPacks::remove_all");
    let pos_base = teardown_body
        .find("BaseVulkanChain::remove_all")
        .expect("teardown_vulkan 缺少 BaseVulkanChain::remove_all");
    assert!(
        pos_host < pos_layouts && pos_layouts < pos_packs && pos_packs < pos_base,
        "退出拆除顺序错误：必须满足 RenderFeatureHost < SetLayouts < CoreRenderPacks < BaseVulkanChain"
    );

    // 2. 设置同步、帧末回写、帧初/槽位回调、特性→扩展分阶段准备、窗口缩放、着色器热重载与提交回执全部自动跟随 RenderFeatureHost
    let driver_mod =
        fs::read_to_string(root.join("driver/mod.rs")).expect("读取 driver/mod.rs 失败");
    let driver_mod_clean = strip_comments_and_strings(&driver_mod);
    assert!(
        driver_mod_clean.contains("extract_feature_settings"),
        "driver/mod.rs 未注册每帧设置同步系统 extract_feature_settings"
    );
    assert!(
        driver_mod_clean.contains("flush_feature_world_updates"),
        "driver/mod.rs 未注册帧末回写系统 flush_feature_world_updates"
    );
    let draw_frame = fs::read_to_string(root.join("driver/render_loop/draw_frame.rs"))
        .expect("读取 draw_frame.rs 失败");
    let draw_frame_clean = strip_comments_and_strings(&draw_frame);
    assert!(
        draw_frame_clean.contains("on_frame_begin_all"),
        "draw_frame.rs 未接入 RenderFeatureHost::on_frame_begin_all"
    );
    assert!(
        draw_frame_clean.contains("on_slot_ready_all"),
        "draw_frame.rs 未接入 RenderFeatureHost::on_slot_ready_all"
    );
    let feature_stage = fs::read_to_string(root.join("driver/render_loop/feature_stage.rs"))
        .expect("读取 feature_stage.rs 失败");
    let feature_stage_clean = strip_comments_and_strings(&feature_stage);
    let pos_feature = feature_stage_clean
        .find("prepare_features(")
        .expect("feature_stage.rs 缺少特性层 prepare_features 调用");
    let pos_ext = feature_stage_clean
        .find("prepare_extensions(")
        .expect("feature_stage.rs 缺少扩展层 prepare_extensions 调用");
    let pos_finalize = feature_stage_clean
        .find("finalize_queue(")
        .expect("feature_stage.rs 缺少队列锁定 finalize_queue 调用");
    assert!(
        pos_feature < pos_ext && pos_ext < pos_finalize,
        "feature_stage.rs 必须严格满足 prepare_features < prepare_extensions < finalize_queue"
    );
    let resize =
        fs::read_to_string(root.join("driver/resize.rs")).expect("读取 resize.rs 失败");
    let resize_compact: String = strip_comments_and_strings(&resize)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert!(
        resize_compact.contains("feature_host.resize_all_idle"),
        "driver/resize.rs 未接入 RenderFeatureHost::resize_all_idle"
    );
    let reloader = fs::read_to_string(root.join("driver/shader_reload/shader_reloader.rs"))
        .expect("读取 shader_reloader.rs 失败");
    let reloader_compact: String = strip_comments_and_strings(&reloader)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert!(
        reloader_compact.contains("feature_host.reload_all_pipelines_idle"),
        "shader_reloader.rs 未接入 RenderFeatureHost::reload_all_pipelines_idle"
    );
    let submit = fs::read_to_string(root.join("driver/render_loop/submit_stage.rs"))
        .expect("读取 submit_stage.rs 失败");
    assert!(
        strip_comments_and_strings(&submit).contains("on_submitted_all"),
        "submit_stage.rs 未接入 RenderFeatureHost::on_submitted_all"
    );

    // 3. 整帧录制按规范执行序接通全部 10 个 RenderPassEvent 注入点
    let record_frame =
        fs::read_to_string(crates_root().join("ash_render_base/src/frame/record_frame.rs"))
            .expect("读取 record_frame.rs 失败");
    let record_clean = strip_comments_and_strings(&record_frame);
    let events = [
        "RenderPassEvent::PreCompute",
        "RenderPassEvent::AfterVisibility",
        "RenderPassEvent::ShadowDepth",
        "RenderPassEvent::AfterGBuffer",
        "RenderPassEvent::PreLighting",
        "RenderPassEvent::AfterComposite",
        "RenderPassEvent::PostOpaqueAtmosphere",
        "RenderPassEvent::PostTransparent",
        "RenderPassEvent::BeforePostLdr",
        "RenderPassEvent::AfterPostLdr",
    ];
    for ev in events {
        assert!(
            record_clean.contains(ev),
            "record_frame.rs 缺少独立通道注入点 {ev}"
        );
    }
    // 校验 record_frame 主流程顶层注入点严格递增（PreCompute/AfterVisibility/PreLighting/AfterComposite 位于对应子阶段内）
    let main_body = record_clean
        .split("pub fn record_frame")
        .nth(1)
        .and_then(|s| s.split("unsafe fn begin_frame_recording").next())
        .expect("未找到 record_frame 主函数体");
    let main_events = [
        "RenderPassEvent::ShadowDepth",
        "RenderPassEvent::AfterGBuffer",
        "RenderPassEvent::PostOpaqueAtmosphere",
        "RenderPassEvent::PostTransparent",
        "RenderPassEvent::BeforePostLdr",
        "RenderPassEvent::AfterPostLdr",
    ];
    let positions: Vec<usize> = main_events
        .iter()
        .map(|s| {
            main_body
                .find(s)
                .unwrap_or_else(|| panic!("record_frame 主体缺少注入点 {s}"))
        })
        .collect();
    assert!(
        positions.windows(2).all(|w| w[0] < w[1]),
        "record_frame 主体注入点顺序异常: {positions:?}"
    );
}

#[test]
fn production_functions_avoid_order_numbered_stage_or_phase_prefixes() {
    let mut violations = Vec::new();
    for (crate_name, crate_src) in all_workspace_crate_src_roots() {
        let mut files = Vec::new();
        collect_rs_files(&crate_src, &mut files);
        for file in files {
            let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name == "tests.rs" || name.ends_with("_tests.rs") {
                continue;
            }
            let rel = format!("{crate_name}/{}", rel_posix(&file, &crate_src));
            let content = fs::read_to_string(&file).expect("读取源文件失败");
            let cleaned = strip_comments_and_strings(&content);
            for (line_no, line) in cleaned.lines().enumerate() {
                let trimmed = line.trim();
                let Some(rest) = trimmed
                    .strip_prefix("fn ")
                    .or_else(|| trimmed.split(" fn ").nth(1))
                else {
                    continue;
                };
                let fn_name: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                let has_order_prefix = ["stage_", "step_", "pass_", "phase_"]
                    .iter()
                    .any(|p| {
                        fn_name.strip_prefix(p).is_some_and(|tail| {
                            tail.chars().next().is_some_and(|c| c.is_ascii_digit())
                        })
                    })
                    || fn_name.contains("phase_a_")
                    || fn_name.contains("phase_b_")
                    || fn_name.contains("phase_c_");
                if has_order_prefix {
                    violations.push(format!(
                        "{rel}:{} `fn {fn_name}` 带顺序编号前缀（调整顺序即失真），请按方法本身职责命名",
                        line_no + 1
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "发现与顺序耦合的函数命名：\n{}",
        violations.join("\n")
    );
}

#[test]
fn migrated_core_features_have_no_backbone_hardwiring() {
    let root = src_root();
    let crates = crates_root();
    // 全部 5 个核心特性包已迁入统一独立通道托管器，不得回流到主干核心容器、帧循环、视图逻辑、工具面板或基础通道实现中
    let migrated_gpu_tokens = [
        "IblGpu",
        "IblFrameDraw",
        "IblInput",
        "IblBakePlan",
        "ShadowGpu",
        "ShadowFrameDraw",
        "ShadowInput",
        "ShadowPlan",
        "ShadowBuildDraw",
        "ShadowCascadeDraw",
        "ShadowScreenDraw",
        "GiGpu",
        "GiFrameDraw",
        "GiFeatureDraw",
        "GiInput",
        "GiFrameState",
        "GiMainDraw",
        "GiDebugDraw",
        "SsaoGpu",
        "SsaoFrameDraw",
        "SsaoFeatureDraw",
        "SsaoInput",
        "ReflectionGpu",
        "ReflectionFrameDraw",
        "ReflectionInput",
    ];
    let migrated_feature_tokens = [
        "IblFeature",
        "ShadowFeature",
        "GiFeature",
        "SsaoFeature",
        "ReflectionFeature",
    ];
    let mut backbone_files: Vec<(String, PathBuf)> = vec![
        (
            "ash_render_base/frame/core_render_packs.rs".to_owned(),
            crates.join("ash_render_base/src/frame/core_render_packs.rs"),
        ),
        (
            "ash_render_base/frame/render_features.rs".to_owned(),
            crates.join("ash_render_base/src/frame/render_features.rs"),
        ),
        (
            "ash_render_base/frame/record_frame.rs".to_owned(),
            crates.join("ash_render_base/src/frame/record_frame.rs"),
        ),
        ("driver/mod.rs".to_owned(), root.join("driver/mod.rs")),
        ("driver/resize.rs".to_owned(), root.join("driver/resize.rs")),
        (
            "driver/view/scene.rs".to_owned(),
            root.join("driver/view/scene.rs"),
        ),
        (
            "driver/view/grade.rs".to_owned(),
            root.join("driver/view/grade.rs"),
        ),
    ];
    let mut render_loop_files = Vec::new();
    collect_rs_files(&root.join("driver/render_loop"), &mut render_loop_files);
    for file in render_loop_files {
        backbone_files.push((rel_posix(&file, &root), file));
    }
    let overlay_src = crates.join("ash_overlay/src");
    let mut overlay_files = Vec::new();
    collect_rs_files(&overlay_src, &mut overlay_files);
    for file in overlay_files {
        backbone_files.push((
            format!("ash_overlay/{}", rel_posix(&file, &overlay_src)),
            file,
        ));
    }

    let mut violations = Vec::new();
    for (rel, full_path) in backbone_files {
        let raw = fs::read_to_string(&full_path)
            .unwrap_or_else(|e| panic!("读取主干文件 {rel} 失败: {e}"));
        let cleaned = strip_comments_and_strings(&raw);
        for token in migrated_gpu_tokens {
            if let Some(lineno) = contains_token_prefix(&cleaned, token) {
                violations.push(format!(
                    "{rel}:{lineno} 出现已迁出特性类型 `{token}`（必须经 RenderFeatureHost + FrameBlackboard 交互）"
                ));
            }
        }
        // 所有主干/基础装配/循环/面板文件均不得直接点名具体 *Feature 类型（由 ash_render_features::FeatureStages 自治装配）
        for token in migrated_feature_tokens {
            if let Some(lineno) = contains_token_prefix(&cleaned, token) {
                violations.push(format!(
                    "{rel}:{lineno} 出现具体特性类型 `{token}`（主干只认 RenderFeatureHost 统一入口）"
                ));
            }
        }
    }

    // 基础 6 大核心通道源码目录自身严禁直接引用任何具体特性类型（只允许引用静态 *_SET_DESC 布局描述符常量）
    let base_src = crates.join("ash_render_base/src");
    let base_pass_dirs = [
        "ray_tracing",
        "visibility",
        "gbuffer",
        "lighting",
        "transparent",
        "post",
    ];
    for dir_rel in base_pass_dirs {
        let mut files = Vec::new();
        collect_rs_files(&base_src.join(dir_rel), &mut files);
        for file in files {
            let rel = format!("ash_render_base/{}", rel_posix(&file, &base_src));
            let raw = fs::read_to_string(&file).expect("读取基础通道源文件失败");
            let cleaned = strip_comments_and_strings(&raw);
            for token in migrated_gpu_tokens
                .iter()
                .chain(migrated_feature_tokens.iter())
            {
                if let Some(lineno) = contains_token_prefix(&cleaned, token) {
                    violations.push(format!(
                        "{rel}:{lineno} 基础通道禁止直接引用具体特性类型 `{token}`（必须经 FrameBlackboard 解耦）"
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "已迁入独立通道范式的特性功能包回流到基础/主干硬连线：\n{}",
        violations.join("\n")
    );
}

#[test]
fn three_tier_boundaries_lock_base_direct_and_all_five_features_hosted() {
    use crate::render::{RenderPackTier, CORE_PACK_MANIFEST};

    // 1. 基础与末段调试壳直管清单必须恰好是 6 基础 + 2 调试壳，零特性残留
    let expected_direct: &[(&str, RenderPackTier)] = &[
        ("RayTracingGpu", RenderPackTier::Base),
        ("VisibilityGpu", RenderPackTier::Base),
        ("GBufferGpu", RenderPackTier::Base),
        ("LightingGpu", RenderPackTier::Base),
        ("TransparentGpu", RenderPackTier::Base),
        ("PostGpu", RenderPackTier::Base),
        ("DebugDrawGpu", RenderPackTier::DebugShell),
        ("OverlayGpu", RenderPackTier::DebugShell),
    ];
    assert_eq!(
        CORE_PACK_MANIFEST, expected_direct,
        "CORE_PACK_MANIFEST 必须严格锁定为 6 基础直管包 + 2 调试壳，禁止将特性包退回直管清单"
    );

    // 2. 全部 5 个核心特性包必须声明为 FeatureTier::Feature（核心常驻不可卸载/不可整包关闭）
    let features_src = crates_root().join("ash_render_features/src");
    let core_feature_files = [
        ("IblFeature", "ibl/ibl_feature.rs"),
        ("ShadowFeature", "shadow/shadow_feature.rs"),
        ("GiFeature", "gi/gi_feature.rs"),
        ("SsaoFeature", "ssao/ssao_feature.rs"),
        ("ReflectionFeature", "reflection/reflection_feature.rs"),
    ];
    for (name, rel) in core_feature_files {
        let raw = fs::read_to_string(features_src.join(rel))
            .unwrap_or_else(|e| panic!("读取特性文件 {rel} 失败: {e}"));
        let cleaned = strip_comments_and_strings(&raw);
        assert!(
            cleaned.contains("FeatureTier::Feature"),
            "{name} ({rel}) 必须声明 FeatureTier::Feature 核心常驻层级"
        );
    }

    // 3. FeatureStages::mount_all 必须按帧内数据依赖序注册全部 5 特性：IBL → Shadow → GI → SSAO → Reflection
    let feature_stages_raw = fs::read_to_string(features_src.join("feature_stages.rs"))
        .expect("读取 feature_stages.rs 失败");
    let feature_stages_clean = strip_comments_and_strings(&feature_stages_raw);
    let mount_body = feature_stages_clean
        .split("pub fn mount_all")
        .nth(1)
        .expect("未找到 FeatureStages::mount_all 函数体");
    let expected_order = [
        "IblFeature::from_stage",
        "ShadowFeature::from_stage",
        "GiFeature::from_stage",
        "SsaoFeature::from_stage",
        "ReflectionFeature::from_stage",
    ];
    let positions: Vec<usize> = expected_order
        .iter()
        .map(|call| {
            mount_body
                .find(call)
                .unwrap_or_else(|| panic!("FeatureStages::mount_all 缺少特性注册调用 {call}"))
        })
        .collect();
    assert!(
        positions.windows(2).all(|w| w[0] < w[1]),
        "特性注册顺序偏离帧内依赖序（要求 IBL < Shadow < GI < SSAO < Reflection）：{positions:?}"
    );
}
