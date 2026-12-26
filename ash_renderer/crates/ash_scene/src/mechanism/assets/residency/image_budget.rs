//! 贴图预算段：预算为 0 直接早退并解除全部降级锁；超支时优先把远处可流送贴图降级到
//! 低清尾部 Mip（显存立降 93%+、永不退回纯白图），仅不可流送贴图才走整张淘汰兜底；
//! 预算有余量时按距离由近到远自动解锁升回全高清 Mip 0。

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;

use ash_common::material::AshMaterial;
use ash_render_core::{ImageCache, ImageMipInfo};

use crate::mechanism::assets::{
    asset_events::{material_texture_slots, AssetRetirements},
    asset_readiness::AssetReadiness,
    instance_ledger::InstanceLedger,
};

use super::{
    image_mip_demand::{estimated_mip_bytes, ImageMipDemand},
    lod_demand::EjectCooldown,
    residency_settings::ResidencySettings,
    residency_stats::ResidencyStats,
};

/// 紧预算漫游置换迟滞系数：只有当已降级贴图比当前最远高清贴图近 25% 以上时才触发以远换近，
/// 防止镜头微动或静止时两张贴图来回升降级抖动。
const SWAP_HYSTERESIS: f32 = 1.25;
/// 单次预算扫描最多以远换近置换几张贴图，保持帧耗时平滑。
const MAX_SWAPS_PER_PASS: usize = 4;

/// 贴图预算段执行器：按预算决定降级/升级或兜底淘汰，跳过本 tick 已置脏的行防止同帧拉锯。
pub(super) struct ImageBudgetPass<'a> {
    pub settings: &'a ResidencySettings,
    pub stats: &'a mut ResidencyStats,
    pub cooldown: &'a mut EjectCooldown,
    pub ledger: &'a mut InstanceLedger,
    pub retirements: &'a mut AssetRetirements,
    pub mip_demand: &'a mut ImageMipDemand,
}

impl ImageBudgetPass<'_> {
    pub(super) fn run(
        &mut self,
        image_cache: &ImageCache,
        std_materials: &Assets<AshMaterial>,
        readiness: Option<&AssetReadiness>,
        cam_pos: Vec3,
        requested_rows: &HashSet<Entity>,
        used_image: u64,
    ) {
        let budget = self.settings.budget_image_bytes;
        self.stats.over_budget_image = false;
        self.stats.used_image_bytes = used_image;
        if budget == 0 {
            self.mip_demand.clear();
            return;
        }
        let image_groups = collect_image_groups(self.ledger, std_materials, cam_pos);

        // 先估算在途升降级落地后的有效显存，避免降级尚未完成前下一帧误伤近处贴图
        let mut effective_used: u64 = 0;
        for (id, gpu, info) in image_cache.iter_resident() {
            let cur_bytes = gpu.alloc_bytes();
            let target_mip = self.mip_demand.pinned_base_mip(id).unwrap_or(0);
            if info.streamable() {
                effective_used = effective_used.saturating_add(estimated_mip_bytes(
                    cur_bytes,
                    info.resident_base_mip,
                    target_mip.min(info.tail_base_mip),
                ));
            } else {
                effective_used = effective_used.saturating_add(cur_bytes);
            }
        }

        let mut over_budget_image = false;
        let mut image_request: Vec<Entity> = Vec::new();
        if effective_used > budget {
            // 第一阶段：遍历全部常驻贴图（无在场引用者视作距离无穷大，最优先降级/淘汰）
            let mut stream_candidates: Vec<(AssetId<Image>, f32, u64, ImageMipInfo)> = image_cache
                .iter_resident()
                .filter_map(|(id, gpu, info)| {
                    if !info.streamable() {
                        return None;
                    }
                    let pinned = self.mip_demand.pinned_base_mip(id).unwrap_or(0);
                    if pinned >= info.tail_base_mip {
                        return None;
                    }
                    let dist = image_groups
                        .get(&id)
                        .map_or(f32::INFINITY, |(d, _)| *d);
                    Some((id, dist, gpu.alloc_bytes(), info))
                })
                .collect();
            stream_candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
            for (id, _dist, cur_bytes, info) in stream_candidates {
                if effective_used <= budget {
                    break;
                }
                if self.cooldown.images.contains_key(&id) {
                    continue;
                }
                let prev_target = self
                    .mip_demand
                    .pinned_base_mip(id)
                    .unwrap_or(0)
                    .min(info.tail_base_mip);
                let prev_est = estimated_mip_bytes(cur_bytes, info.resident_base_mip, prev_target);
                let next_est =
                    estimated_mip_bytes(cur_bytes, info.resident_base_mip, info.tail_base_mip);
                if self.mip_demand.pin_coarse(id, info.tail_base_mip) {
                    self.cooldown
                        .images
                        .insert(id, self.settings.eject_cooldown_frames);
                    effective_used = effective_used.saturating_sub(prev_est.saturating_sub(next_est));
                }
            }

            // 第二阶段（兜底）：不可流送贴图与孤立常驻贴图按距离倒序淘汰
            if effective_used > budget {
                let mut fallback_candidates: Vec<(AssetId<Image>, f32, u64)> = image_cache
                    .iter_resident()
                    .filter_map(|(id, gpu, info)| {
                        let is_orphan = !image_groups.contains_key(&id);
                        if info.streamable() && !is_orphan {
                            return None;
                        }
                        let dist = image_groups
                            .get(&id)
                            .map_or(f32::INFINITY, |(d, _)| *d);
                        Some((id, dist, gpu.alloc_bytes()))
                    })
                    .collect();
                fallback_candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
                for (id, _dist, bytes) in fallback_candidates {
                    if effective_used <= budget {
                        break;
                    }
                    if self.cooldown.images.contains_key(&id) {
                        continue;
                    }
                    if image_groups
                        .get(&id)
                        .is_some_and(|(_, rows)| rows.iter().any(|r| requested_rows.contains(r)))
                    {
                        continue;
                    }
                    self.retirements.eject_image(id);
                    self.cooldown
                        .images
                        .insert(id, self.settings.eject_cooldown_frames);
                    effective_used = effective_used.saturating_sub(bytes);
                }
            }
            over_budget_image = effective_used > budget;
        } else {
            // 预算有余量：按距离由近到远解除降级锁，让近处贴图重新升回全高清 Mip 0
            let mut upgrade_candidates: Vec<(AssetId<Image>, f32, u64, ImageMipInfo)> = image_groups
                .iter()
                .filter_map(|(id, (dist, _))| {
                    let pinned = self.mip_demand.pinned_base_mip(*id)?;
                    let gpu = image_cache.image(*id)?;
                    let info = image_cache.mip_info(*id)?;
                    if pinned == 0 || !info.streamable() {
                        return None;
                    }
                    Some((*id, *dist, gpu.alloc_bytes(), info))
                })
                .collect();
            upgrade_candidates.sort_by(|a, b| a.1.total_cmp(&b.1));
            let mut remaining_upgrades: Vec<(AssetId<Image>, f32, u64)> = Vec::new();
            for (id, dist, cur_bytes, info) in upgrade_candidates {
                if self.cooldown.images.contains_key(&id) {
                    continue;
                }
                let pinned = self
                    .mip_demand
                    .pinned_base_mip(id)
                    .unwrap_or(0)
                    .min(info.tail_base_mip);
                let cur_est = estimated_mip_bytes(cur_bytes, info.resident_base_mip, pinned);
                let full_est = estimated_mip_bytes(cur_bytes, info.resident_base_mip, 0);
                let delta = full_est.saturating_sub(cur_est);
                if effective_used.saturating_add(delta) <= budget {
                    self.mip_demand.release(id);
                    effective_used = effective_used.saturating_add(delta);
                } else if delta > 0 {
                    remaining_upgrades.push((id, dist, delta));
                }
            }

            // 紧预算漫游以远换近：如果新靠近的低清贴图明显近于当前最远的高清贴图，
            // 先把远处高清贴图降回低清尾部腾出额度，再把近处贴图升回全高清，带迟滞防来回抖动。
            if !remaining_upgrades.is_empty() {
                let mut evictable_hd: Vec<(AssetId<Image>, f32, u64, u32)> = image_cache
                    .iter_resident()
                    .filter_map(|(id, gpu, info)| {
                        if self.cooldown.images.contains_key(&id) {
                            return None;
                        }
                        if !info.streamable() {
                            return None;
                        }
                        let pinned = self.mip_demand.pinned_base_mip(id).unwrap_or(0);
                        if pinned > 0 {
                            return None;
                        }
                        let cur_bytes = gpu.alloc_bytes();
                        let cur_est = estimated_mip_bytes(cur_bytes, info.resident_base_mip, 0);
                        let tail_est =
                            estimated_mip_bytes(cur_bytes, info.resident_base_mip, info.tail_base_mip);
                        let freed = cur_est.saturating_sub(tail_est);
                        let dist = image_groups
                            .get(&id)
                            .map_or(f32::INFINITY, |(d, _)| *d);
                        (freed > 0).then_some((id, dist, freed, info.tail_base_mip))
                    })
                    .collect();
                evictable_hd.sort_by(|a, b| b.1.total_cmp(&a.1));

                let (to_downgrade, to_upgrade) = plan_near_for_far_swaps(
                    &remaining_upgrades,
                    &evictable_hd,
                    effective_used,
                    budget,
                    SWAP_HYSTERESIS,
                    MAX_SWAPS_PER_PASS,
                );
                for (id, tail_mip) in to_downgrade {
                    if self.mip_demand.pin_coarse(id, tail_mip) {
                        self.cooldown
                            .images
                            .insert(id, self.settings.eject_cooldown_frames);
                    }
                }
                for id in to_upgrade {
                    if self.mip_demand.release(id) {
                        self.cooldown
                            .images
                            .insert(id, self.settings.eject_cooldown_frames);
                    }
                }
            }

            // 仍缺席的非流送/被淘汰贴图按原半径规则重请求（跳过已失败贴图身份防死循环置脏）
            for (id, (dist, rows)) in &image_groups {
                if *dist <= self.settings.request_radius
                    && image_cache.resident(*id).is_none()
                    && !self.cooldown.images.contains_key(id)
                    && !readiness.is_some_and(|r| r.image_failed(*id))
                {
                    image_request.extend(rows.iter().copied());
                }
            }
        }
        for entity in &image_request {
            self.ledger.mark_dirty(*entity);
        }
        self.stats.over_budget_image = over_budget_image;
        self.stats.used_image_bytes = used_image;
    }
}

/// 贴图聚合：材质 → (最近引用行距离, 引用行) → 贴图 → (最近距离, 引用行)。
fn collect_image_groups(
    ledger: &InstanceLedger,
    std_materials: &Assets<AshMaterial>,
    cam_pos: Vec3,
) -> HashMap<AssetId<Image>, (f32, Vec<Entity>)> {
    let mut mat_dist: HashMap<AssetId<AshMaterial>, (f32, Vec<Entity>)> = HashMap::new();
    for (entity, row) in ledger.rows() {
        let dist = (row.model.w_axis.truncate() - cam_pos).length();
        let e = mat_dist
            .entry(row.material.id())
            .or_insert((f32::INFINITY, Vec::new()));
        e.0 = e.0.min(dist);
        e.1.push(entity);
    }
    let mut image_groups: HashMap<AssetId<Image>, (f32, Vec<Entity>)> = HashMap::new();
    for (mat_id, (dist, rows)) in &mat_dist {
        let Some(material) = std_materials.get(*mat_id) else {
            continue;
        };
        for id in material_texture_slots(material) {
            let e = image_groups
                .entry(id)
                .or_insert((f32::INFINITY, Vec::new()));
            e.0 = e.0.min(*dist);
            e.1.extend(rows.iter().copied());
        }
    }
    image_groups
}

/// 紧预算漫游以远换近规划：
/// - `near_upgrades` 按距离从近到远排列 `(id, dist, extra_bytes)`；
/// - `far_hd` 按距离从远到近排列 `(id, dist, freed_bytes, tail_mip)`；
/// - 只有当最远高清贴图比当前待升级近处贴图远 `hysteresis` 倍以上，且腾挪后不超过 `budget` 时才成交。
fn plan_near_for_far_swaps<Id: Copy>(
    near_upgrades: &[(Id, f32, u64)],
    far_hd: &[(Id, f32, u64, u32)],
    mut effective_used: u64,
    budget: u64,
    hysteresis: f32,
    max_swaps: usize,
) -> (Vec<(Id, u32)>, Vec<Id>) {
    let mut to_downgrade = Vec::new();
    let mut to_upgrade = Vec::new();
    let mut far_cursor = 0usize;

    for &(up_id, up_dist, up_delta) in near_upgrades {
        if to_upgrade.len() >= max_swaps {
            break;
        }
        // 预算已够直接升（前一次以远换近释放了多余空间）
        if effective_used.saturating_add(up_delta) <= budget {
            effective_used = effective_used.saturating_add(up_delta);
            to_upgrade.push(up_id);
            continue;
        }
        // 试探从 far_cursor 起需要降级几张明显更远的高清贴图才能腾出 up_delta
        let mut probe_cursor = far_cursor;
        let mut probe_used = effective_used;
        while probe_cursor < far_hd.len() && probe_used.saturating_add(up_delta) > budget {
            let (_far_id, far_dist, freed, _tail_mip) = far_hd[probe_cursor];
            if far_dist.total_cmp(&(up_dist * hysteresis)).is_le() {
                break;
            }
            probe_used = probe_used.saturating_sub(freed);
            probe_cursor += 1;
        }
        if probe_used.saturating_add(up_delta) <= budget {
            for &(far_id, _far_dist, _freed, tail_mip) in &far_hd[far_cursor..probe_cursor] {
                to_downgrade.push((far_id, tail_mip));
            }
            far_cursor = probe_cursor;
            effective_used = probe_used.saturating_add(up_delta);
            to_upgrade.push(up_id);
        } else {
            // 当前最远高清图都不比这批近处图远足够多，后面的候选更远，直接结束
            break;
        }
    }

    (to_downgrade, to_upgrade)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_for_far_swap_upgrades_close_and_downgrades_distant() {
        let near = [(1u32, 30.0, 400), (2u32, 50.0, 400)];
        let far = [(10u32, 200.0, 450, 3), (11u32, 180.0, 450, 3)];
        let (down, up) = plan_near_for_far_swaps(&near, &far, 950, 1000, 1.25, 4);
        assert_eq!(down, vec![(10, 3), (11, 3)]);
        assert_eq!(up, vec![1, 2]);
    }

    #[test]
    fn near_for_far_swap_respects_hysteresis_and_prevents_thrash() {
        // 远处 110m 不到近处 100m 的 1.25 倍，不触发置换
        let near = [(1u32, 100.0, 400)];
        let far = [(10u32, 110.0, 450, 3)];
        let (down, up) = plan_near_for_far_swaps(&near, &far, 950, 1000, 1.25, 4);
        assert!(down.is_empty());
        assert!(up.is_empty());
    }
}
