//! 账本与驻留池的统一查询快照与设置写端口。
//!
//! 统一承接 `InstanceLedger` + `MeshPool` 的可绘常驻行采集、按 mesh 聚类的驻留视图、
//! GPU 缺口位图对账与驻留设置原子写入，避免 `remote/` 与上层重复手写遍历循环与参数校验。

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;

use ash_common::material::AshMaterial;

use ash_render_core::{decode_lod_gap_bits, instance_abi::conservative_world_aabb, MeshPool};

use super::{AssetInvalidations, GapMode, GapSnapshot, InstanceLedger, ResidencySettings};

/// 单条已分配实例槽且网格已常驻的可绘行快照。
#[derive(Clone, Copy, Debug)]
pub struct ResidentInstanceSnapshot {
    pub entity: Entity,
    pub slot: u32,
    pub mesh_id: AssetId<Mesh>,
    pub material_id: AssetId<AshMaterial>,
    pub model: Mat4,
    pub local_aabb: ([f32; 3], [f32; 3]),
}

impl ResidentInstanceSnapshot {
    /// 按与 GPU 相同的保守算法把局部 AABB 变换到世界空间。
    pub fn world_aabb(&self) -> ([f32; 3], [f32; 3]) {
        conservative_world_aabb(&self.model, self.local_aabb.0, self.local_aabb.1)
    }
}

/// 采集全部“已获实例槽且网格已常驻”的账本行。
///
/// 优先按 `row.bound` 绑定的实际锚档查驻留槽（与 GPU 对象表同源），再回退基准 `row.mesh.id()`，
/// 返回结构保留基准 `mesh_id` 供 `lod_census` 识别 `LodGroups` 组归属。
pub fn collect_resident_instances(
    ledger: &InstanceLedger,
    pool: &MeshPool,
) -> Vec<ResidentInstanceSnapshot> {
    let mut out = Vec::with_capacity(ledger.len());
    for (entity, row) in ledger.rows() {
        let Some(slot) = row.instance_slot else {
            continue;
        };
        let mesh_id = row.mesh.id();
        let Some(mesh_slot) = row
            .bound
            .and_then(|(bound_id, _, _)| pool.resident(bound_id))
            .or_else(|| pool.resident(mesh_id))
        else {
            continue;
        };
        out.push(ResidentInstanceSnapshot {
            entity,
            slot,
            mesh_id,
            material_id: row.material.id(),
            model: row.model,
            local_aabb: mesh_slot.local_aabb,
        });
    }
    out
}

/// 按 mesh 资产身份聚合的驻留视图行（按最近引用距离升序）。
#[derive(Clone, Copy, Debug)]
pub struct MeshResidencyRow {
    pub mesh: AssetId<Mesh>,
    pub resident: bool,
    pub min_dist: f32,
    pub rows: usize,
    pub invalidating: bool,
}

/// 汇总所有在场账本行引用的 mesh 驻留状态、最近距离与失效标记，按 `min_dist` 升序排列。
pub fn collect_mesh_residency_rows(
    ledger: &InstanceLedger,
    pool: &MeshPool,
    invalidations: &AssetInvalidations,
    cam_pos: Vec3,
) -> Vec<MeshResidencyRow> {
    let mut seen: HashMap<AssetId<Mesh>, (f32, usize)> = HashMap::new();
    for (_, row) in ledger.rows() {
        let dist = (row.model.w_axis.truncate() - cam_pos).length();
        let entry = seen.entry(row.mesh.id()).or_insert((f32::INFINITY, 0));
        entry.0 = entry.0.min(dist);
        entry.1 += 1;
    }
    let mut out: Vec<MeshResidencyRow> = seen
        .into_iter()
        .map(|(mesh, (min_dist, rows))| MeshResidencyRow {
            mesh,
            resident: pool.resident(mesh).is_some(),
            min_dist,
            rows,
            invalidating: invalidations.mesh_pending(mesh),
        })
        .collect();
    out.sort_by(|a, b| a.min_dist.total_cmp(&b.min_dist));
    out
}

/// 驻留管理器设置增量更新载荷（逐项可选，缺省表示保持原值）。
#[derive(Clone, Copy, Debug, Default)]
pub struct ResidencySettingsUpdate {
    pub enabled: Option<bool>,
    pub budget_mesh_bytes: Option<u64>,
    pub request_radius: Option<f32>,
    pub eject_cooldown_frames: Option<u32>,
    pub budget_image_bytes: Option<u64>,
    pub fine_grained: Option<bool>,
    pub floor_anchor: Option<bool>,
}

/// 原子校验并写入 [`ResidencySettings`]；`request_radius` 非有限正数时零写入拒绝。
///
/// # Errors
/// `request_radius` 非有限数或 `<= 0`。
pub fn apply_residency_settings(
    settings: &mut ResidencySettings,
    update: ResidencySettingsUpdate,
) -> Result<(), String> {
    if let Some(radius) = update.request_radius
        && (!radius.is_finite() || radius <= 0.0)
    {
        return Err(format!("request_radius {radius} 非法（须为有限正数）"));
    }
    if let Some(enabled) = update.enabled {
        settings.enabled = enabled;
    }
    if let Some(budget) = update.budget_mesh_bytes {
        settings.budget_mesh_bytes = budget;
    }
    if let Some(radius) = update.request_radius {
        settings.request_radius = radius;
    }
    if let Some(cooldown) = update.eject_cooldown_frames {
        settings.eject_cooldown_frames = cooldown;
    }
    if let Some(budget) = update.budget_image_bytes {
        settings.budget_image_bytes = budget;
    }
    if let Some(fine) = update.fine_grained {
        settings.fine_grained = fine;
    }
    if let Some(floor) = update.floor_anchor {
        settings.floor_anchor = floor;
    }
    Ok(())
}

/// 单个非零 GPU 缺口槽的解码行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GapCensusRow {
    pub slot: usize,
    pub bits: u32,
    pub levels: Vec<u32>,
    pub has_row: bool,
}

/// 解码 `GapSnapshot` 中的全部非零槽，并与 `InstanceLedger` 现役槽集对账陈旧项。
pub fn collect_gap_census(ledger: &InstanceLedger, snapshot: &GapSnapshot) -> Vec<GapCensusRow> {
    let row_slots: HashSet<u32> = ledger
        .rows()
        .filter_map(|(_, row)| row.instance_slot)
        .collect();
    snapshot
        .bits
        .iter()
        .enumerate()
        .filter(|(_, bits)| **bits != 0)
        .map(|(slot, &bits)| GapCensusRow {
            slot,
            bits,
            levels: decode_lod_gap_bits(bits),
            has_row: row_slots.contains(&(slot as u32)),
        })
        .collect()
}

/// 校验并更新缺口请求模式（`None` 表示只读当前模式）。
///
/// # Errors
/// 模式名不在 `off` / `gpu_only` / `merged` 集合内。
pub fn apply_gap_mode(
    settings: &mut ResidencySettings,
    mode: Option<&str>,
) -> Result<GapMode, String> {
    if let Some(raw) = mode {
        settings.gap_mode = GapMode::parse(raw)?;
    }
    Ok(settings.gap_mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_residency_settings_rejects_bad_radius_atomically() {
        let mut settings = ResidencySettings {
            enabled: false,
            request_radius: 12.0,
            ..Default::default()
        };
        let err = apply_residency_settings(
            &mut settings,
            ResidencySettingsUpdate {
                enabled: Some(true),
                request_radius: Some(f32::NAN),
                ..Default::default()
            },
        );
        assert!(err.is_err());
        assert!(!settings.enabled);
        assert_eq!(settings.request_radius, 12.0);

        assert!(apply_residency_settings(
            &mut settings,
            ResidencySettingsUpdate {
                enabled: Some(true),
                request_radius: Some(25.0),
                ..Default::default()
            }
        )
        .is_ok());
        assert!(settings.enabled);
        assert_eq!(settings.request_radius, 25.0);
    }

    #[test]
    fn collect_gap_census_flags_stale_and_live_slots() {
        let ledger = InstanceLedger::default();
        let snapshot = GapSnapshot {
            bound: 4,
            bits: vec![0, 0b101, 0, 0b10],
        };
        let rows = collect_gap_census(&ledger, &snapshot);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].slot, 1);
        assert_eq!(rows[0].levels, vec![0, 2]);
        assert!(!rows[0].has_row);
        assert_eq!(rows[1].slot, 3);
        assert_eq!(rows[1].levels, vec![1]);
        assert!(!rows[1].has_row);
    }
}
