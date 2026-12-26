//! 大场景生成与 chunk 组织方法族：`generate_scene` 程序化铺实例（批量克隆共享
//! 资产，账本自动入行，驻留资产零重传）；`generate_chunks`/`chunk_census`/
//! `chunk_despawn` 是 chunk 身份与整块增删——"资产复用/块边界可观察"与"整块
//! 增删走账"的驱动面与证据通道。
//!
//! 操作本体在 [`ash_scene::generate_chunks`] 等机制层封装，本模块只做协议参数校验与序列化。
//! 写操作是场景编辑意图，不涉及读数回灌绘制决策。

use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use ash_macros::system;

use ash_render_core::instance_abi::OBJECT_TABLE_CAPACITY;
use ash_scene::{
    chunk_census as chunk_census_rows, despawn_chunk, generate_chunks, generate_instances,
    resolve_primitive_source, ChunkGenParams, SceneGenParams,
};

use super::objects::object_op_error;
use crate::common::params::{invalid_params, parse_params};

/// `ash_renderer/generate_scene` 的请求参数：源实体缺省 = 场景里第一个
/// 可渲染 primitive（省去先查再铺的两步）；其余全显式——复现的前提是
/// 参数自足。
#[derive(serde::Deserialize)]
struct GenerateSceneParams {
    #[serde(default)]
    source: Option<Entity>,
    count: u32,
    columns: u32,
    spacing: f32,
    seed: u64,
    #[serde(default)]
    jitter: Option<f32>,
}

/// `ash_renderer/generate_scene`：批量克隆铺实例（共享资产柄 + 网格抖动
/// 布局，种子固定可复现）。账本次帧入行，驻留资产零上传；返回计数与
/// 首尾实体（入行对账锚点）。
#[system]
pub(crate) fn generate_scene(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: GenerateSceneParams =
        parse_params(params, "params 缺失：需要 count/columns/spacing/seed")?;
    if p.count > OBJECT_TABLE_CAPACITY {
        return Err(invalid_params(format!(
            "单次生成 count={} 超出对象表上限 {}",
            p.count, OBJECT_TABLE_CAPACITY
        )));
    }
    let source = resolve_primitive_source(world, p.source).map_err(object_op_error)?;
    let readback = generate_instances(
        world,
        SceneGenParams {
            source,
            count: p.count,
            columns: p.columns,
            spacing: p.spacing,
            seed: p.seed,
            jitter: p.jitter.unwrap_or(0.0),
        },
    )
    .map_err(object_op_error)?;
    Ok(json!({
        "spawned": readback.spawned,
        "first": readback.first.to_string(),
        "last": readback.last.to_string(),
        "mesh": readback.mesh.to_string(),
        "material": readback.material.to_string(),
    }))
}

/// `ash_renderer/generate_chunks` 的请求参数：块内实例排布由生成器定
///（列数 = ceil(sqrt(instances_per_chunk))），调用方给块阵与间距。
#[derive(serde::Deserialize)]
struct GenerateChunksParams {
    #[serde(default)]
    source: Option<Entity>,
    chunk_grid: u32,
    instances_per_chunk: u32,
    spacing: f32,
    seed: u64,
    #[serde(default)]
    jitter: Option<f32>,
}

/// `ash_renderer/generate_chunks`：chunk 化批量生成——每轴 `chunk_grid` 块
///（空间网格，块边界即空间边界），每块一个根实体 + 子树实例。返回块/实例
/// 计数与首尾根实体。
#[system]
pub(crate) fn generate_chunks_cmd(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: GenerateChunksParams = parse_params(
        params,
        "params 缺失：需要 chunk_grid/instances_per_chunk/spacing/seed",
    )?;
    let total_instances = u64::from(p.chunk_grid)
        .saturating_mul(u64::from(p.chunk_grid))
        .saturating_mul(u64::from(p.instances_per_chunk));
    if total_instances > u64::from(OBJECT_TABLE_CAPACITY) {
        return Err(invalid_params(format!(
            "单次 chunk 总实例数 {total_instances} 超出对象表上限 {}",
            OBJECT_TABLE_CAPACITY
        )));
    }
    let source = resolve_primitive_source(world, p.source).map_err(object_op_error)?;
    let readback = generate_chunks(
        world,
        ChunkGenParams {
            source,
            chunk_grid: p.chunk_grid,
            instances_per_chunk: p.instances_per_chunk,
            spacing: p.spacing,
            seed: p.seed,
            jitter: p.jitter.unwrap_or(0.0),
        },
    )
    .map_err(object_op_error)?;
    Ok(json!({
        "chunks": readback.chunks,
        "instances": readback.instances,
        "first_root": readback.first_root.to_string(),
        "last_root": readback.last_root.to_string(),
        "mesh": readback.mesh.to_string(),
        "material": readback.material.to_string(),
    }))
}

/// `ash_renderer/chunk_census`：chunk 盘点（只读）——在场块清单（id/根
/// 实体/原点/边长/成员数）与总量。复用对账口：total_members 应等于
/// increment_stats 的 rows 增量；块边界读数 = 逐块 origin/extent/members。
#[system]
pub(crate) fn chunk_census(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let rows = chunk_census_rows(world);
    let total_members: usize = rows.iter().map(|r| r.members).sum();
    let chunks: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "entity": r.entity.to_string(),
                "origin": [r.origin.x, r.origin.y, r.origin.z],
                "extent": r.extent,
                "members": r.members,
            })
        })
        .collect();
    Ok(json!({
        "chunk_count": chunks.len(),
        "total_members": total_members,
        "chunks": chunks,
    }))
}

/// `ash_renderer/chunk_despawn` 的请求参数。
#[derive(serde::Deserialize)]
struct ChunkDespawnParams {
    id: u32,
}

/// `ash_renderer/chunk_despawn`：整块删除——按 id 找根，根连子树递归
/// despawn；逐 primitive 的 Removed 通道自动清账（整树清账的批量形态）。
/// 返回根实体（对账锚点：increment_stats 的 removed_rows 增量应等于该块
/// members）。
#[system]
pub(crate) fn chunk_despawn(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: ChunkDespawnParams = parse_params(params, "params 缺失：需要 id")?;
    let root = despawn_chunk(world, p.id).map_err(object_op_error)?;
    Ok(json!({
        "chunk": p.id,
        "root": root.to_string(),
        "note": "removed_rows 结果见 increment_stats（次帧生效）",
    }))
}
