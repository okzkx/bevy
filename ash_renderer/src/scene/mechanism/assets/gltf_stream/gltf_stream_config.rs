//! 轻量 glTF/glb 流式进场器的运行配置与加载模式切换（支持命令行与 BRP 双轨 A/B 对照）。

use bevy::prelude::Resource;

/// 场景加载模式：流式分批进场 vs 原 Bevy 整包加载（用于 A/B 对照与兼容回退）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SceneLoaderMode {
    /// 流式分批进场：秒读 JSON 骨架，后台按视距分批随机读取网格与贴图。
    #[default]
    Stream,
    /// 原整包模式：走 Bevy 内置 `GltfLoader`（`#Scene0`）。
    Legacy,
}

impl SceneLoaderMode {
    /// 用于日志、面板与 BRP 输出的短字符串。
    #[allow(dead_code)]
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stream => "stream",
            Self::Legacy => "legacy",
        }
    }

    /// 解析命令行或 BRP 传入的模式字符串。
    ///
    /// # Errors
    /// 非 `stream` / `legacy`。
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stream" => Ok(Self::Stream),
            "legacy" => Ok(Self::Legacy),
            other => Err(format!("未知加载模式 {other}（仅支持 stream / legacy）")),
        }
    }
}

/// 解析启动参数 `--scene-loader stream|legacy`（缺省或非法时回退默认 `Stream`）。
#[must_use]
pub fn scene_loader_mode_from_args() -> SceneLoaderMode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(idx) = args.iter().position(|a| a == "--scene-loader") else {
        return SceneLoaderMode::default();
    };
    match args.get(idx + 1).filter(|v| !v.starts_with("--")) {
        Some(v) => match SceneLoaderMode::parse(v) {
            Ok(mode) => mode,
            Err(e) => {
                bevy::log::warn!("--scene-loader 参数无效（{e}），回退默认 stream 模式");
                SceneLoaderMode::default()
            }
        },
        None => {
            bevy::log::warn!("--scene-loader 缺值，回退默认 stream 模式");
            SceneLoaderMode::default()
        }
    }
}

/// 轻量流式进场器每帧主线程合流预算配置。
#[derive(Resource, Clone, Copy, Debug)]
pub struct GltfStreamConfig {
    /// 默认进场模式（可经 `--scene-loader` 或 BRP 热切）。
    pub default_mode: SceneLoaderMode,
    /// 每帧主线程最多把多少个后台建好的网格写入 `Assets<Mesh>`。
    pub meshes_per_frame: usize,
    /// 每帧主线程最多把多少张后台解好的贴图写入 `Assets<Image>`。
    pub images_per_frame: usize,
    /// 每帧主线程合流网格/贴图的 CPU 时间预算（毫秒）。
    pub insert_budget_ms: f32,
}

impl Default for GltfStreamConfig {
    fn default() -> Self {
        Self {
            default_mode: scene_loader_mode_from_args(),
            meshes_per_frame: 64,
            images_per_frame: 16,
            insert_budget_ms: 4.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loader_mode_parses_case_insensitively() {
        assert_eq!(SceneLoaderMode::parse("stream"), Ok(SceneLoaderMode::Stream));
        assert_eq!(SceneLoaderMode::parse("LEGACY"), Ok(SceneLoaderMode::Legacy));
        assert!(SceneLoaderMode::parse("unknown").is_err());
    }
}
