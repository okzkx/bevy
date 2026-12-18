//! 空间分块（[`SceneChunk`]）批量生成、盘点与整块销毁。
//! 块根携带 `SceneChunk` 与世界原点 `Transform`，块内实例以 `ChildOf(root)` 挂为直接子实体。

use bevy::prelude::*;

use crate::common::material::AshMaterial;
use crate::scene::mechanism::{primitive_parts, ObjectOpError};

use super::scene_gen::{add_jitter, check_layout, grid_offset};

/// 生成期空间归属；chunk 根标识一块，实例作为其子实体。
/// 成员关系不随实体移动更新；chunk 用于 CPU 侧盘点与整块增删。
#[derive(Component, Debug, Clone, Copy)]
pub struct SceneChunk {
    /// 生成期唯一编号（按既有最大 id + 1 递增）；census/despawn 按 id 寻址。
    pub id: u32,
    /// 块原点（世界坐标，根实体的 translation）。
    pub origin: Vec3,
    /// 块边长（列数 × spacing；相邻根实体原点相距 extent）。
    pub extent: f32,
}

/// chunk 化生成参数：每轴 `chunk_grid` 块、每块 `instances_per_chunk` 实例。
#[derive(Debug, Clone)]
pub struct ChunkGenParams {
    /// 克隆源（可渲染 primitive）：柄与基础变换（旋转/缩放）的来源。
    pub source: Entity,
    /// 每轴 chunk 数（总块数 = chunk_grid²）。
    pub chunk_grid: u32,
    /// 每 chunk 实例数。
    pub instances_per_chunk: u32,
    /// 相邻实例的网格间距（世界单位）。
    pub spacing: f32,
    /// 随机种子：抖动位置的散列基。
    pub seed: u64,
    /// 位置抖动幅度（世界单位；x/z 分别偏移 [-jitter, jitter)；0 = 整齐网格）。
    pub jitter: f32,
}

/// chunk 化生成读回：块/实例计数与首尾根实体（census 对账锚点）。
#[derive(Debug)]
pub struct ChunkGenReadback {
    pub chunks: u32,
    pub instances: u32,
    pub first_root: Entity,
    pub last_root: Entity,
    pub mesh: AssetId<Mesh>,
    pub material: AssetId<AshMaterial>,
}

/// 按网格位置生成 chunk，每块包含网格实例，并可通过根实体整块增删。
/// 抖动散列使用跨块的平坦索引，同参数重跑得到相同位置；编号自动续接既有最大 id + 1。
///
/// # Errors
/// 参数为 0、spacing 非正、jitter 为负或生成总量/编号溢出时拒绝。
pub fn generate_chunks(
    world: &mut World,
    p: ChunkGenParams,
) -> Result<ChunkGenReadback, ObjectOpError> {
    if p.chunk_grid == 0 || p.instances_per_chunk == 0 {
        return Err(ObjectOpError::InvalidParams(
            "chunk_grid/instances_per_chunk 须 > 0".into(),
        ));
    }
    check_layout(p.spacing, p.jitter)?;
    let (mesh, material, base) = primitive_parts(world, p.source)?;
    // 块内按近似方阵排列。
    let cols = (p.instances_per_chunk as f32).sqrt().ceil() as u32;
    let extent = cols as f32 * p.spacing;
    // 总量溢出 u32 = 参数非法（spawn 前拒绝，不产出半批实体）
    let Some((total_chunks, total_instances)) = p
        .chunk_grid
        .checked_mul(p.chunk_grid)
        .and_then(|chunks| Some((chunks, chunks.checked_mul(p.instances_per_chunk)?)))
    else {
        return Err(ObjectOpError::InvalidParams(format!(
            "chunk_grid²×instances_per_chunk 溢出 u32（chunk_grid {}，instances_per_chunk {}）",
            p.chunk_grid, p.instances_per_chunk
        )));
    };
    // 编号接续既有在场 chunk 最大 id + 1，避免重复调用产生重号 SceneChunk.id。
    let id_base = world
        .query::<&SceneChunk>()
        .iter(world)
        .map(|chunk| chunk.id)
        .max()
        .map_or(0, |max_id| max_id.saturating_add(1));
    if id_base.checked_add(total_chunks).is_none() {
        return Err(ObjectOpError::InvalidParams(format!(
            "chunk 编号溢出 u32（起始 {id_base}，新增 {total_chunks}）"
        )));
    }
    let mut flat = 0u32; // 跨块平坦计数（抖动散列的 index）
    let mut first_root = None;
    let mut last_root = None;
    for cz in 0..p.chunk_grid {
        for cx in 0..p.chunk_grid {
            let id = id_base + cz * p.chunk_grid + cx;
            let origin = Vec3::new(cx as f32 * extent, 0.0, cz as f32 * extent);
            let root = world
                .spawn((
                    SceneChunk { id, origin, extent },
                    Transform::from_translation(origin),
                    Name::new(format!("chunk{id}")),
                ))
                .id();
            first_root.get_or_insert(root);
            last_root = Some(root);
            for i in 0..p.instances_per_chunk {
                let mut local = grid_offset(i, cols, p.spacing);
                add_jitter(&mut local, p.seed, flat, p.jitter);
                flat += 1;
                let mut transform = base;
                // 坑：块原点由父级传播，子实体 translation 必须保持块内坐标。
                transform.translation = local;
                world.spawn((
                    mesh.clone(),
                    material.clone(),
                    transform,
                    Name::new(format!("chunk{id}/inst{flat:05}")),
                    ChildOf(root),
                ));
            }
        }
    }
    // chunk_grid 已校验为正，至少会生成一个根实体。
    let (Some(first_root), Some(last_root)) = (first_root, last_root) else {
        return Err(ObjectOpError::InvalidParams(
            "chunk 生成未产出任何块".into(),
        ));
    };
    Ok(ChunkGenReadback {
        chunks: total_chunks,
        instances: total_instances,
        first_root,
        last_root,
        mesh: mesh.0.id(),
        material: material.0.id(),
    })
}

/// 单个 chunk 的盘点结果。
#[derive(Debug)]
pub struct ChunkCensusRow {
    pub id: u32,
    pub entity: Entity,
    pub origin: Vec3,
    pub extent: f32,
    /// 直接子实体中带 `Mesh3d` 的数量。
    pub members: usize,
}

/// 返回在场 chunk 清单；归属按 `SceneChunk` 记录值读取，不按当前位置重算。
#[must_use]
pub fn chunk_census(world: &mut World) -> Vec<ChunkCensusRow> {
    let mut q = world.query::<(Entity, &SceneChunk, Option<&Children>)>();
    let mut rows: Vec<ChunkCensusRow> = q
        .iter(world)
        .map(|(entity, chunk, children)| ChunkCensusRow {
            id: chunk.id,
            entity,
            origin: chunk.origin,
            extent: chunk.extent,
            members: children
                .map(|c| {
                    c.iter()
                        .filter(|e| world.get::<Mesh3d>(*e).is_some())
                        .count()
                })
                .unwrap_or(0),
        })
        .collect();
    rows.sort_by_key(|r| r.id);
    rows
}

/// 删除指定 chunk 根及其子树。
///
/// # Errors
/// chunk id 不在场（`ChunkMissing`）。
pub fn despawn_chunk(world: &mut World, id: u32) -> Result<Entity, ObjectOpError> {
    let mut q = world.query::<(Entity, &SceneChunk)>();
    let root = q
        .iter(world)
        .find(|(_, chunk)| chunk.id == id)
        .map(|(entity, _)| entity)
        .ok_or(ObjectOpError::ChunkMissing(id))?;
    world
        .try_despawn(root)
        .map_err(|e| ObjectOpError::InvalidParams(format!("chunk {id} despawn 失败：{e}")))?;
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_generate_chunks_assigns_unique_ids_and_attaches_children() {
        let mut world = World::new();
        let src = world
            .spawn((
                Mesh3d(Handle::<Mesh>::default()),
                crate::common::material::AshMeshMaterial(Handle::<AshMaterial>::default()),
                Transform::IDENTITY,
            ))
            .id();
        let params = ChunkGenParams {
            source: src,
            chunk_grid: 2,
            instances_per_chunk: 2,
            spacing: 2.0,
            seed: 42,
            jitter: 0.0,
        };
        generate_chunks(&mut world, params.clone()).expect("首批 chunk 生成应成功");
        generate_chunks(&mut world, params).expect("二次 chunk 生成应成功");
        let rows = chunk_census(&mut world);
        let ids: Vec<u32> = rows.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![0, 1, 2, 3, 4, 5, 6, 7]);
        assert!(rows.iter().all(|r| r.members == 2));
    }
}
