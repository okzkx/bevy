//! 着色器编译与反射管线的类型化错误（启动期加载失败冒泡优雅退出，运行期热重载失败保留旧管线）。

use std::fmt;
use std::path::PathBuf;

/// WGSL 展开、校验、布局守卫、ABI 反射或 SPIR-V 校验失败时的结构化错误。
#[derive(Debug)]
pub enum ShaderCompileError {
    /// 读写文件或遍历目录失败。
    Io { path: PathBuf, source: std::io::Error },
    /// `// #import <name>` 里的片段名非法。
    InvalidImportName { file: PathBuf, name: String },
    /// 公共片段存在循环引用。
    CyclicImport { file: PathBuf, chain: String },
    /// 导入的公共片段文件不存在。
    MissingImport { file: PathBuf, fragment: PathBuf },
    /// 不同分类子目录下出现重名的入口文件 stem。
    DuplicateEntryStem {
        stem: String,
        first: PathBuf,
        second: PathBuf,
    },
    /// 着色器目录下没有发现任何入口 `.wgsl` 文件。
    EmptyShaderDir { dir: PathBuf },
    /// WGSL 语法解析失败。
    WgslParse { stem: String, message: String },
    /// WGSL 结构体跨端布局与宿主守卫不一致。
    HostLayoutViolation { stem: String, message: String },
    /// 全量加载或热重载复检发现悬空的布局守卫条目。
    UnusedHostLayoutGate {
        name: &'static str,
        stem: Option<&'static str>,
    },
    /// naga IR 语义与能力校验失败。
    NagaValidate { stem: String, message: String },
    /// naga 输出 SPIR-V 失败。
    SpvWrite { stem: String, message: String },
    /// ABI 反射遇到宿主尚未支持的阶段、绑定数组或资源类型。
    UnsupportedAbi { stem: String, message: String },
    /// `spirv-val` 校验在原生与补丁形态下均未通过。
    SpirvValidationFailed {
        stem: String,
        native_error: String,
        patch_error: String,
    },
}

impl fmt::Display for ShaderCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "读写 {} 失败: {source}", path.display()),
            Self::InvalidImportName { file, name } => write!(
                f,
                "{}: 非法片段名 `{name}`（只允许 `/` 分隔的 [A-Za-z0-9_] 路径段，对应 shaders/common/<name>.wgsl）",
                file.display()
            ),
            Self::CyclicImport { file, chain } => {
                write!(f, "{}: 公共片段循环引用 {chain}", file.display())
            }
            Self::MissingImport { file, fragment } => {
                write!(
                    f,
                    "{}: 导入的片段 {} 不存在",
                    file.display(),
                    fragment.display()
                )
            }
            Self::DuplicateEntryStem {
                stem,
                first,
                second,
            } => write!(
                f,
                "入口重名 `{stem}`（{} 与 {} 冲突；不同分类目录不允许同名入口）",
                first.display(),
                second.display()
            ),
            Self::EmptyShaderDir { dir } => {
                write!(f, "{} 下没有任何入口 .wgsl 文件", dir.display())
            }
            Self::WgslParse { stem, message } => write!(f, "[{stem}] WGSL 解析失败:\n{message}"),
            Self::HostLayoutViolation { stem, message } => {
                write!(f, "[{stem}] 跨端布局校验失败: {message}")
            }
            Self::UnusedHostLayoutGate { name, stem } => write!(
                f,
                "HOST_LAYOUT_GATE 悬空条目：{name}（stem={stem:?}）未被任何已编译 WGSL 命中"
            ),
            Self::NagaValidate { stem, message } => {
                write!(f, "[{stem}] naga IR 校验失败:\n{message}")
            }
            Self::SpvWrite { stem, message } => write!(f, "[{stem}] SPIR-V 生成失败: {message}"),
            Self::UnsupportedAbi { stem, message } => {
                write!(f, "[{stem}] ABI 反射不受支持: {message}")
            }
            Self::SpirvValidationFailed {
                stem,
                native_error,
                patch_error,
            } => write!(
                f,
                "[{stem}] 补丁后仍被 spirv-val 拒——模块无合法形态\n-- 原生错误 --\n{native_error}\n-- 补丁后错误 --\n{patch_error}"
            ),
        }
    }
}

impl std::error::Error for ShaderCompileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
