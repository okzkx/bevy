//! 驻留全量决策规划器：网格身份聚合、GPU 缺口归并、半径请求、预算淘汰与 LOD 档位需求。

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;

use ash_render_core::{
    aabb_screen_rect, aabb_visible, instance_abi::conservative_world_aabb, lod_raw_level, MeshPool,
    MAX_LOD_LEVELS,
};

use crate::mechanism::assets::{
    asset_events::AssetRetirements, asset_readiness::AssetReadiness,
    instance_ledger::InstanceLedger, lod_groups::LodGroups,
};

use super::{
    lod_demand::{
        evaluate_lod_levels, has_ready_gap_asset, EjectCooldown, GapSnapshot, LodDemand,
        FLOOR_LEVEL, LEVELS,
    },
    residency_settings::{anchor_level, sort_eviction_candidates, GapMode, ResidencySettings},
    residency_stats::ResidencyStats,
};

/// 身份聚合的一组：最近引用行距离、任一行视锥内、引用行清单、驻留态（pool.resident 同源）。
pub(super) struct Group {
    pub min_dist: f32,
    pub in_frustum: bool,
    pub rows: Vec<Entity>,
    pub resident: bool,
}

/// mesh 身份 → 组。
pub(super) type Groups = HashMap<AssetId<Mesh>, Group>;

/// 身份聚合（账本只读走访）：视锥判定只对已驻留身份做（未驻留无包围盒）。
pub(super) fn aggregate_groups(
    ledger: &InstanceLedger,
    pool: &MeshPool,
    cam_pos: Vec3,
    planes: &[Vec4; 6],
) -> Groups {
    let mut groups: Groups = HashMap::new();
    for (entity, row) in ledger.rows() {
        let id = row.mesh.id();
        let dist = (row.model.w_axis.truncate() - cam_pos).length();
        let g = groups.entry(id).or_insert(Group {
            min_dist: f32::INFINITY,
            in_frustum: false,
            rows: Vec::new(),
            resident: pool.resident(id).is_some(),
        });
        g.min_dist = g.min_dist.min(dist);
        g.rows.push(entity);
        if !g.in_frustum
            && let Some(slot) = pool.resident(id)
        {
            let (wmin, wmax) =
                conservative_world_aabb(&row.model, slot.local_aabb.0, slot.local_aabb.1);
            g.in_frustum = aabb_visible(planes, wmin.into(), wmax.into());
        }
    }
    groups
}

/// LOD 选档的相机输入（期望档 CPU 参照，与 GPU 选档同 threshold 同 screen）。
pub(super) struct LodView<'a> {
    pub view_proj: &'a Mat4,
    pub screen: [f32; 2],
    pub threshold_px: f32,
}

/// 全量 tick 的段间共享账：早退判定之后各段共用的设置/读源与写入目标。
pub(super) struct FullPass<'a> {
    pub settings: &'a ResidencySettings,
    pub pool: &'a MeshPool,
    pub lod_groups: &'a LodGroups,
    pub readiness: Option<&'a AssetReadiness>,
    pub stats: &'a mut ResidencyStats,
    pub cooldown: &'a mut EjectCooldown,
    pub ledger: &'a mut InstanceLedger,
    pub retirements: &'a mut AssetRetirements,
}

impl FullPass<'_> {
    fn is_mesh_blocked(&self, id: AssetId<Mesh>) -> bool {
        self.cooldown.meshes.contains_key(&id)
            || self.readiness.is_some_and(|r| r.mesh_failed(id))
    }
    /// GPU 缺口合并：快照逐槽位图经账本反查行并聚合到基准身份；陈旧缺口如实计数丢弃。
    pub(super) fn collect_gaps(&mut self, snapshot: &GapSnapshot) -> HashMap<AssetId<Mesh>, u32> {
        let mut gap_by_base: HashMap<AssetId<Mesh>, u32> = HashMap::new();
        if self.settings.gap_mode == GapMode::Off || snapshot.bits.is_empty() {
            return gap_by_base;
        }
        let mut slot_bases: HashMap<u32, AssetId<Mesh>> = HashMap::new();
        for (_entity, row) in self.ledger.rows() {
            if let Some(slot) = row.instance_slot {
                slot_bases.insert(slot, row.mesh.id());
            }
        }
        for (slot, bits) in snapshot.bits.iter().enumerate() {
            if *bits == 0 {
                continue;
            }
            self.stats.gap_slots_last += 1;
            let Some(&base) = slot_bases.get(&(slot as u32)) else {
                self.stats.gap_stale_total += 1;
                continue;
            };
            *gap_by_base.entry(base).or_insert(0u32) |= bits;
        }
        gap_by_base
    }

    /// 缺口请求裁决（CPU 拍板）：逐档复核驻留与冷却窗，仍缺且未冷却的组引用行进请求行集。
    pub(super) fn gap_request_rows(
        &mut self,
        groups: &Groups,
        gap_by_base: &HashMap<AssetId<Mesh>, u32>,
    ) -> Vec<Entity> {
        let mut gap_rows: Vec<Entity> = Vec::new();
        for (base_id, bits) in gap_by_base {
            let Some(g) = groups.get(base_id) else {
                continue;
            };
            let Some(levels) = self.lod_groups.levels_of(*base_id) else {
                continue;
            };
            if has_ready_gap_asset(
                *bits,
                levels,
                *base_id,
                |id| self.pool.resident(id).is_some(),
                |id| self.is_mesh_blocked(id),
            ) {
                self.stats.gap_assets_last += 1;
                gap_rows.extend(g.rows.iter().copied());
            }
        }
        gap_rows
    }

    /// 半径请求：非驻留 ∧ 半径内 ∧ 冷却已过 → 全部引用行进请求行集。
    pub(super) fn radius_request_rows(&mut self, groups: &Groups) -> Vec<Entity> {
        let mut request_rows: Vec<Entity> = Vec::new();
        let mut requested_ids = 0usize;
        for (id, g) in groups {
            if g.resident || g.min_dist > self.settings.request_radius {
                continue;
            }
            if self.is_mesh_blocked(*id) {
                continue;
            }
            if self.settings.floor_anchor && self.lod_groups.levels_of(*id).is_some() {
                continue;
            }
            requested_ids += 1;
            request_rows.extend(g.rows.iter().copied());
        }
        self.stats.requested = requested_ids;
        self.stats.requested_rows_last = request_rows.len();
        request_rows
    }

    /// mesh 预算淘汰：used > 预算 → 视锥外优先、距离远优先逐个出账。预算 0 = 不设限。
    pub(super) fn eject_meshes_over_budget(&mut self, groups: &Groups, mut used: u64) {
        let budget = self.settings.budget_mesh_bytes;
        self.stats.over_budget = false;
        if budget > 0 && used > budget {
            let mut candidates: Vec<(AssetId<Mesh>, bool, f32, u64)> = groups
                .iter()
                .filter(|(_, g)| g.resident)
                .filter_map(|(id, g)| {
                    let slot = self.pool.resident(*id)?;
                    Some((
                        *id,
                        g.in_frustum,
                        g.min_dist,
                        slot.vertex.size + slot.index.size,
                    ))
                })
                .collect();
            sort_eviction_candidates(&mut candidates);
            for (id, _in_frustum, _dist, bytes) in candidates {
                if used <= budget {
                    break;
                }
                if let Some(g) = groups.get(&id) {
                    for entity in &g.rows {
                        self.ledger.mark_lod_dirty(*entity);
                    }
                }
                self.retirements.eject_mesh(id);
                self.cooldown
                    .meshes
                    .insert(id, self.settings.eject_cooldown_frames);
                used = used.saturating_sub(bytes);
                self.stats.ejected_total += 1;
                self.stats.ejected_last += 1;
            }
            self.stats.over_budget = used > budget;
        }
        self.stats.used_mesh_bytes = used;
    }

    /// LOD 档位段：逐组算需求集（锚 ∪ 期望档 ∪ 缺口档）→ 位图发布 → 需求档缺席请求 → 非需求档淘汰。
    pub(super) fn lod_pass(
        &mut self,
        groups: &Groups,
        gap_by_base: &HashMap<AssetId<Mesh>, u32>,
        view: &LodView<'_>,
        lod_demand: &mut LodDemand,
        request_rows: &mut Vec<Entity>,
    ) {
        let (settings, pool, lod_groups) = (self.settings, self.pool, self.lod_groups);
        let fine = settings.fine_grained || settings.floor_anchor;
        let mut lod_levels_resident = 0usize;
        for (base_id, g) in groups {
            let Some(group_levels) = lod_groups.levels_of(*base_id) else {
                continue;
            };
            let mut needed = [false; LEVELS];
            needed[anchor_level(settings.floor_anchor, group_levels[FLOOR_LEVEL].is_some())
                as usize] = true;
            if settings.gap_mode != GapMode::GpuOnly {
                self.mark_expected_levels(&mut needed, g, group_levels, view);
            }
            let gap_mask = gap_by_base.get(base_id).copied().unwrap_or(0u32);
            let mut merged = needed;
            for (level, merged_l) in merged.iter_mut().enumerate() {
                *merged_l |= gap_mask >> level & 1 == 1;
            }
            if settings.floor_anchor {
                let anchor = anchor_level(true, group_levels[FLOOR_LEVEL].is_some()) as usize;
                let mut mask = 0u32;
                for (level, needed_l) in merged.iter().enumerate() {
                    if !*needed_l {
                        continue;
                    }
                    let cooling_missing = level != anchor
                        && group_levels[level].as_ref().is_some_and(|h| {
                            let id = h.id();
                            pool.resident(id).is_none() && self.cooldown.meshes.contains_key(&id)
                        });
                    if !cooling_missing {
                        mask |= 1 << level;
                    }
                }
                lod_demand.levels.insert(*base_id, mask);
            }
            if let Some(handle) = &group_levels[FLOOR_LEVEL]
                && pool.resident(handle.id()).is_some()
            {
                self.stats.floor_groups_resident += 1;
            }
            let (resident_variants, any_needed_ready) = evaluate_lod_levels(
                &needed,
                group_levels,
                |id| pool.resident(id).is_some(),
                |id| self.is_mesh_blocked(id),
            );
            lod_levels_resident += resident_variants;
            if fine
                && settings.gap_mode != GapMode::GpuOnly
                && any_needed_ready
                && g.min_dist <= settings.request_radius
            {
                request_rows.extend(g.rows.iter().copied());
            }
            if fine {
                self.eject_unneeded_levels(&merged, g, group_levels);
            }
        }
        self.stats.lod_levels_resident = lod_levels_resident;
    }

    fn mark_expected_levels(
        &self,
        needed: &mut [bool; LEVELS],
        g: &Group,
        group_levels: &[Option<Handle<Mesh>>; LEVELS],
        view: &LodView<'_>,
    ) {
        let pool = self.pool;
        for row in g.rows.iter().filter_map(|entity| self.ledger.row(*entity)) {
            let Some(slot) = pool.resident(row.mesh.id()).or_else(|| {
                group_levels[FLOOR_LEVEL]
                    .as_ref()
                    .and_then(|h| pool.resident(h.id()))
            }) else {
                continue;
            };
            if let Some((px_min, px_max, _)) = aabb_screen_rect(
                view.view_proj,
                &row.model,
                slot.local_aabb.0,
                slot.local_aabb.1,
                view.screen,
            ) {
                let size = (px_max.x - px_min.x).max(px_max.y - px_min.y);
                let raw = lod_raw_level(size, view.threshold_px, MAX_LOD_LEVELS);
                needed[raw as usize] = true;
            }
        }
    }

    fn eject_unneeded_levels(
        &mut self,
        merged: &[bool; LEVELS],
        g: &Group,
        group_levels: &[Option<Handle<Mesh>>; LEVELS],
    ) {
        let eject_start = usize::from(!self.settings.floor_anchor);
        for (level, needed_l) in merged.iter().enumerate().skip(eject_start) {
            if *needed_l {
                continue;
            }
            let Some(handle) = &group_levels[level] else {
                continue;
            };
            let level_id = handle.id();
            if self.pool.resident(level_id).is_none()
                || self.cooldown.meshes.contains_key(&level_id)
            {
                continue;
            }
            self.retirements.eject_mesh(level_id);
            self.cooldown
                .meshes
                .insert(level_id, self.settings.eject_cooldown_frames);
            self.stats.lod_levels_ejected_total += 1;
            for entity in &g.rows {
                self.ledger.mark_lod_dirty(*entity);
            }
        }
    }

    /// 请求行集落账：缺口请求行并入，返回本 tick 已置脏的行集（贴图段排除用）。
    pub(super) fn commit_requests(
        &mut self,
        mut request_rows: Vec<Entity>,
        gap_rows: &[Entity],
    ) -> HashSet<Entity> {
        request_rows.extend(gap_rows.iter().copied());
        self.stats.gap_rows_last = gap_rows.len();
        self.stats.gap_rows_total += gap_rows.len() as u64;
        for entity in &request_rows {
            self.ledger.mark_dirty(*entity);
        }
        self.stats.requested_rows_total += request_rows.len() as u64;
        request_rows.into_iter().collect()
    }
}
