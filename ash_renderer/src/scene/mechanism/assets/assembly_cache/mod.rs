//! 维护 DrawList 可绘行的增量缓存。账本变更点标记待重估行，帧循环只读缓存视图。
//!
//! 一类型一文件：`AssemblyCache` / `AssemblyView` 各占一个子文件，本 `mod.rs`
//! 统一重导出，旧导入路径 `assets::assembly_cache::X` 保持不变。

mod assembly_cache_type;
mod assembly_view;

use bevy::{asset::AssetId, pbr::StandardMaterial};

use super::ledger::InstanceRow;

pub(crate) use self::assembly_cache_type::AssemblyCache;
pub(crate) use self::assembly_view::AssemblyView;

/// 可绘行的组装产物：(实例槽, 材质身份, alpha<1)。
type Drawable = (u32, AssetId<StandardMaterial>, bool);

/// 组装可绘判定闭包：行 → (槽号, 材质身份, alpha<1)；None = 暂缓。
pub(crate) type AssemblyEval<'a> = &'a mut dyn FnMut(&InstanceRow) -> Option<Drawable>;
