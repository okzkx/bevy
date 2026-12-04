use bevy::prelude::*;

/// 对象操作被拒绝的原因。
#[derive(Debug)]
pub enum ObjectOpError {
    /// 目标实体不在 World。
    EntityMissing(Entity),
    /// 源实体不是可渲染 primitive（缺 Mesh3d/MeshMaterial3d）。
    SourceNotPrimitive(Entity),
    /// 目标实体缺要求的组件。
    ComponentMissing(&'static str, Entity),
    /// 请求没带任何要动的量。
    NothingToDo,
    /// 目标实体的材质资产不在容器里（槽写操作无处可写）。
    MaterialAssetMissing(Entity),
    /// 资产路径解析失败（坏标签/坏 source 语法，如 `file.gltf#`）。
    InvalidAssetPath(String),
    /// 请求参数形状非法（数值域越界等；与"缺参数"的 NothingToDo 分列）。
    InvalidParams(String),
    /// chunk id 不在场（整块操作按生成期编号寻址）。
    ChunkMissing(u32),
}
