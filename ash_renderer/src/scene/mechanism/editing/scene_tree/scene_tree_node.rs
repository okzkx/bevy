use bevy::prelude::*;

pub(crate) struct SceneTreeNode {
    pub(crate) label: String,
    /// 子实体清单（含不相关者，消费方按表过滤）。
    pub(crate) children: Vec<Entity>,
    /// 是否有父实体。
    has_parent: bool,
}

impl SceneTreeNode {
    /// 拆文件前同处一模块可直接写字段；跨文件构造改走这里，字段可见性不变。
    pub(crate) fn new(label: String, children: Vec<Entity>, has_parent: bool) -> Self {
        Self {
            label,
            children,
            has_parent,
        }
    }

    pub(crate) fn has_parent(&self) -> bool {
        self.has_parent
    }
}
