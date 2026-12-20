//! 受管场景根实体标记：挂在启动进场与 `load_world` 生成的场景根实体上，
//! 与宿主主相机、主方向光与全局系统实体严格隔离，供 `unload_world` 安全递归销毁。

use bevy::prelude::*;

/// 受管场景根实体标记（记录该根实体对应的资产相对路径，零 Vulkan 依赖）。
#[derive(Component, Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagedSceneRoot {
    pub path: String,
}

impl ManagedSceneRoot {
    /// 按场景相对路径构造受管根标记。
    #[must_use]
    pub fn new(path: impl Into<String>) -> Self {
        Self { path: path.into() }
    }
}
