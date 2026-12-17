//! 外部 `shaders/` 目录解析：支持环境变量覆盖、开发实例自动探测与发布版无目录静默回退内置。

use std::path::{Path, PathBuf};

/// 外部着色器目录的环境变量名（显式设为空、`none` 或 `builtin` 可强制关闭热重载并回退内置）。
pub const SHADERS_DIR_ENV: &str = "ASH_SHADERS_DIR";

/// 启动时解析外部着色器目录的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShaderDirResolution {
    /// 找到可监听的外部 `shaders/` 目录。
    Found(PathBuf),
    /// 未找到或显式禁用，静默回退使用编译期内嵌着色器。
    BuiltinFallback(String),
}

/// 按运行环境解析外部 `shaders/` 目录。
pub(crate) fn resolve_shaders_dir() -> ShaderDirResolution {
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

fn resolve_with_inputs(
    env_val: Option<&str>,
    cwd: Option<&Path>,
    exe_dir: Option<&Path>,
    dev_instance: bool,
    manifest_shaders: &Path,
) -> ShaderDirResolution {
    if let Some(raw) = env_val {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("none")
            || trimmed.eq_ignore_ascii_case("builtin")
        {
            return ShaderDirResolution::BuiltinFallback(format!(
                "环境变量 {SHADERS_DIR_ENV} 已关闭外部着色器目录，使用内置着色器"
            ));
        }
        let path = PathBuf::from(trimmed);
        if path.is_dir() {
            return ShaderDirResolution::Found(canonical_or_original(path));
        }
        return ShaderDirResolution::BuiltinFallback(format!(
            "环境变量 {SHADERS_DIR_ENV} 指向的目录不存在（{}），已自动回退内置着色器",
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
        // 保证缺目录的独立发布包在本机也干净回退内嵌着色器。
        if let Some(exe_dir) = exe_dir {
            candidates.push(exe_dir.join("shaders"));
        }
        if let Some(cwd) = cwd {
            candidates.push(cwd.join("shaders"));
        }
    }

    for candidate in candidates {
        if candidate.is_dir() {
            return ShaderDirResolution::Found(canonical_or_original(candidate));
        }
    }
    ShaderDirResolution::BuiltinFallback(
        "未找到外部 shaders 目录，已自动回退使用编译期内嵌着色器".to_owned(),
    )
}

fn canonical_or_original(path: PathBuf) -> PathBuf {
    std::fs::canonicalize(&path).unwrap_or(path)
}

/// 与 `remote/mod.rs` 同口径：判断当前 exe 是否直接从 cargo `target/<profile>/` 启动。
fn is_dev_instance() -> bool {
    let Some(profile_dir) = Path::new(env!("OUT_DIR")).ancestors().nth(3) else {
        return false;
    };
    let (Ok(exe), Ok(profile_dir)) = (
        std::env::current_exe().and_then(std::fs::canonicalize),
        std::fs::canonicalize(profile_dir),
    ) else {
        return false;
    };
    exe.starts_with(profile_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_override_handles_missing_and_builtin_flags() {
        let missing = resolve_with_inputs(
            Some("Z:/definitely_missing_shaders_dir_14_2"),
            None,
            None,
            true,
            Path::new("shaders"),
        );
        assert!(matches!(missing, ShaderDirResolution::BuiltinFallback(_)));

        let disabled = resolve_with_inputs(
            Some("builtin"),
            None,
            None,
            true,
            Path::new("shaders"),
        );
        assert!(matches!(disabled, ShaderDirResolution::BuiltinFallback(_)));

        let repo_shaders = Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
        let explicit = resolve_with_inputs(
            Some(repo_shaders.to_str().expect("UTF-8 路径")),
            None,
            None,
            false,
            Path::new("ignored"),
        );
        assert!(matches!(explicit, ShaderDirResolution::Found(_)));
    }

    #[test]
    fn published_instance_falls_back_when_no_adjacent_shaders_dir() {
        let empty = std::env::temp_dir().join("ash_renderer_no_shaders_14_2");
        let _ = std::fs::remove_dir_all(&empty);
        std::fs::create_dir_all(&empty).expect("建空临时目录");
        let repo_shaders = Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");

        // 发布版即便本机源码树有 shaders/，也不回摸源码树，必须干净回退内置
        let pub_res =
            resolve_with_inputs(None, Some(&empty), Some(&empty), false, &repo_shaders);
        assert!(matches!(pub_res, ShaderDirResolution::BuiltinFallback(_)));

        // 开发实例可以回落到 CARGO_MANIFEST_DIR/shaders
        let dev_res =
            resolve_with_inputs(None, Some(&empty), Some(&empty), true, &repo_shaders);
        assert!(matches!(dev_res, ShaderDirResolution::Found(_)));

        let _ = std::fs::remove_dir_all(&empty);
    }
}
