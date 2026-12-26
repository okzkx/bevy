//! 场景编辑与生成层的统一错误枚举：对象操作（[`ObjectOpError`]）、资产内容修改
//! （[`AssetOpError`]）与 Transform 编辑（[`TransformEditError`]）。
//!
//! 集中落在此处避免 `editing/` 与 `generation/` 各处循环引用具体操作模块，
//! 协议层（`remote/`）与面板层（`overlay/`）只做单向错误码翻译。

use bevy::prelude::Entity;
use wgpu_types::TextureFormat;

/// 对象操作与场景生成被拒绝的原因。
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
    /// 必需的 World 资源缺席（如 `AssetServer`/`Assets<Mesh>`/`Assets<StandardMaterial>`）。
    ResourceMissing(&'static str),
}

/// 资产内容写操作被拒的原因。
#[derive(Debug)]
pub enum AssetOpError {
    /// 目标实体不在 World。
    EntityMissing(Entity),
    /// 目标实体不是可渲染 primitive（缺 Mesh3d/MeshMaterial3d）。
    TargetNotPrimitive(Entity),
    /// 槽拷贝源实体不是可渲染 primitive。
    SourceNotPrimitive(Entity),
    /// 柄在资产容器查无（资产已卸载/句柄悬空）。
    AssetMissing(&'static str),
    /// mesh 缺 POSITION 属性或非 F32 三元布局，顶点缩放拒绝。
    MeshPositionsUnsupported,
    /// image 非无符号 4 字节 RGBA 族格式，像素 tint 拒绝。
    ImageFormatUnsupported(TextureFormat),
    /// 参数域不合法（PBR 标量出界或非有限数等）。
    InvalidParams(&'static str),
    /// 请求没带任何要动的量。
    NothingToDo,
}

/// Transform 编辑被拒的原因：目标实体不在 World、实体缺 Transform 或参数含非有限数值。
#[derive(Debug)]
pub enum TransformEditError {
    EntityMissing,
    TransformMissing,
    InvalidParams(&'static str),
}
