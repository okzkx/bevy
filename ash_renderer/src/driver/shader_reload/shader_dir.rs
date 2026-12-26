//! 外部 `shaders/` 目录与磁盘缓存目录解析：支持环境变量覆盖、开发实例自动探测源码树与发布版仅认随包同级目录。

use std::path::{Path, PathBuf};

/// 外部着色器目录的环境变量名（优先于自动探测）。
pub const SHADERS_DIR_ENV: &str = "ASH_SHADERS_DIR";

/// 着色器内容哈希磁盘缓存目录的环境变量名（设为空、`none` 或 `off` 时关闭磁盘缓存）。
pub const SHADER_CACHE_DIR_ENV: &str = "ASH_SHADER_CACHE_DIR";

/// 按运行环境解析外部 `shaders/` 目录。
///
/// # Errors
/// 环境变量指向的目录不存在，或所有候选路径均未发现外部 `shaders/` 目录。
pub(crate) fn resolve_shaders_dir() -> Result<PathBuf, String> {
    let env_val = std::env::var(SHADERS_DIR_ENV).ok();
    let cwd = std::env::current_dir().ok();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let manifest_shaders = Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
    resolve_with_inputs(
        env_val.as_deref(),
        cwd.as_deref(),
        exe_dir.as_deref(),
        is_dev_instance(),
        &manifest_shaders,
    )
}

/// 按运行环境解析着色器本地磁盘缓存目录（`None` 表示关闭缓存）。
pub(crate) fn resolve_shader_cache_dir() -> Option<PathBuf> {
    let env_val = std::env::var(SHADER_CACHE_DIR_ENV).ok();
    let dev_cache = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".temp")
        .join("shader_cache");
    let pub_cache = std::env::temp_dir().join("ash_renderer_shader_cache");
    resolve_cache_with_inputs(env_val.as_deref(), is_dev_instance(), &dev_cache, &pub_cache)
}

fn resolve_with_inputs(
    env_val: Option<&str>,
    cwd: Option<&Path>,
    exe_dir: Option<&Path>,
    dev_instance: bool,
    manifest_shaders: &Path,
) -> Result<PathBuf, String> {
    if let Some(raw) = env_val {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(format!(
                "环境变量 {SHADERS_DIR_ENV} 为空，请指定有效的外部 shaders/ 目录"
            ));
        }
        let path = PathBuf::from(trimmed);
        if path.is_dir() {
            return Ok(canonical_or_original(path));
        }
        return Err(format!(
            "环境变量 {SHADERS_DIR_ENV} 指向的外部 shaders 目录不存在：{}",
            path.display()
        ));
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if dev_instance {
        if let Some(cwd) = cwd {
            candidates.push(cwd.join("ash_renderer").join("shaders"));
            candidates.push(cwd.join("shaders"));
        }
        if let Some(exe_dir) = exe_dir {
            candidates.push(exe_dir.join("shaders"));
        }
        candidates.push(manifest_shaders.to_path_buf());
    } else {
        // 发布版只认 exe 同级或当前目录下的 `shaders/`，绝不反向摸回源码树，
        // 保证 `/publish` 独立产物完全自洽。
        if let Some(exe_dir) = exe_dir {
            candidates.push(exe_dir.join("shaders"));
        }
        if let Some(cwd) = cwd {
            candidates.push(cwd.join("shaders"));
        }
    }

    for candidate in &candidates {
        if candidate.is_dir() {
            return Ok(canonical_or_original(candidate.clone()));
        }
    }
    let searched: Vec<String> = candidates.iter().map(|p| p.display().to_string()).collect();
    Err(format!(
        "未找到外部 shaders/ 目录（已检查：{}；请确认随包 shaders/ 目录完整或设置 {SHADERS_DIR_ENV}）",
        searched.join(" | ")
    ))
}

fn resolve_cache_with_inputs(
    env_val: Option<&str>,
    dev_instance: bool,
    dev_cache: &Path,
    pub_cache: &Path,
) -> Option<PathBuf> {
    if let Some(raw) = env_val {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("none")
            || trimmed.eq_ignore_ascii_case("off")
        {
            return None;
        }
        return Some(PathBuf::from(trimmed));
    }
    if dev_instance {
        Some(dev_cache.to_path_buf())
    } else {
        Some(pub_cache.to_path_buf())
    }
}

fn canonical_or_original(path: PathBuf) -> PathBuf {
    std::fs::canonicalize(&path).unwrap_or(path)
}

/// 与 `ash_remote` 同口径：判断当前 exe 是否直接从 cargo `target/` 构建产物目录启动。
/// 兼容不同 Cargo 版本的 `OUT_DIR` 层级（`build/<crate>-<hash>/out` 与 `build/<crate>/<hash>/out`）。
pub(in crate::driver) fn is_dev_instance() -> bool {
    let Ok(exe) = std::env::current_exe().and_then(std::fs::canonicalize) else {
        return false;
    };
    let target_dir = option_env!("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../target"));
    if let Ok(canonical_target) = std::fs::canonicalize(&target_dir)
        && exe.starts_with(&canonical_target)
    {
        return true;
    }
    if let Some(profile_dir) = profile_dir_from_out_dir(Path::new(env!("OUT_DIR")))
        && let Ok(canonical_profile) = std::fs::canonicalize(profile_dir)
    {
        return exe.starts_with(&canonical_profile);
    }
    false
}

/// 从编译期 `OUT_DIR` 向上定位 `build/` 的父目录（即 `target/<profile>/`）。
fn profile_dir_from_out_dir(out_dir: &Path) -> Option<&Path> {
    out_dir
        .ancestors()
        .find(|p| p.file_name().and_then(|n| n.to_str()) == Some("build"))
        .and_then(Path::parent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_override_validates_directory_existence() {
        let missing = resolve_with_inputs(
            Some("Z:/definitely_missing_shaders_dir_15_9"),
            None,
            None,
            true,
            Path::new("shaders"),
        );
        assert!(missing.is_err());

        let blank = resolve_with_inputs(Some("  "), None, None, true, Path::new("shaders"));
        assert!(blank.is_err());

        let repo_shaders = Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
        let explicit = resolve_with_inputs(
            Some(repo_shaders.to_str().expect("UTF-8 路径")),
            None,
            None,
            false,
            Path::new("ignored"),
        );
        assert!(explicit.is_ok());
    }

    #[test]
    fn published_instance_uses_adjacent_shaders_and_never_reaches_source_tree() {
        let empty = std::env::temp_dir().join("ash_renderer_no_shaders_15_9");
        let _ = std::fs::remove_dir_all(&empty);
        std::fs::create_dir_all(&empty).expect("建空临时目录");
        let repo_shaders = Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");

        // 发布版缺同级 shaders/ 时不回摸源码树，必须明确报错
        let pub_missing =
            resolve_with_inputs(None, Some(&empty), Some(&empty), false, &repo_shaders);
        assert!(pub_missing.is_err());

        // 发布版同级有 shaders/ 时立即命中
        let pub_shaders = empty.join("shaders");
        std::fs::create_dir_all(&pub_shaders).expect("建同级 shaders 目录");
        let pub_found =
            resolve_with_inputs(None, Some(&empty), Some(&empty), false, &repo_shaders);
        assert!(pub_found.is_ok());

        // 开发实例回落到 CARGO_MANIFEST_DIR/shaders
        let empty_dev = std::env::temp_dir().join("ash_renderer_dev_empty_15_9");
        let _ = std::fs::remove_dir_all(&empty_dev);
        std::fs::create_dir_all(&empty_dev).expect("建开发空目录");
        let dev_res = resolve_with_inputs(
            None,
            Some(&empty_dev),
            Some(&empty_dev),
            true,
            &repo_shaders,
        );
        assert!(dev_res.is_ok());

        let _ = std::fs::remove_dir_all(&empty);
        let _ = std::fs::remove_dir_all(&empty_dev);
    }

    #[test]
    fn profile_dir_from_out_dir_handles_classic_and_nested_cargo_layouts() {
        let classic = Path::new("D:/repo/target/debug/build/ash_renderer-abcd1234/out");
        let nested = Path::new("D:/repo/target/debug/build/ash_renderer/abcd1234/out");
        assert_eq!(
            profile_dir_from_out_dir(classic),
            Some(Path::new("D:/repo/target/debug"))
        );
        assert_eq!(
            profile_dir_from_out_dir(nested),
            Some(Path::new("D:/repo/target/debug"))
        );
    }

    #[test]
    fn cache_dir_respects_env_and_dev_vs_publish_defaults() {
        let dev = Path::new("dev_cache");
        let pub_dir = Path::new("pub_cache");
        assert_eq!(
            resolve_cache_with_inputs(None, true, dev, pub_dir),
            Some(dev.to_path_buf())
        );
        assert_eq!(
            resolve_cache_with_inputs(None, false, dev, pub_dir),
            Some(pub_dir.to_path_buf())
        );
        assert_eq!(
            resolve_cache_with_inputs(Some("off"), true, dev, pub_dir),
            None
        );
        assert_eq!(
            resolve_cache_with_inputs(Some("custom_cache"), true, dev, pub_dir),
            Some(PathBuf::from("custom_cache"))
        );
    }
}
