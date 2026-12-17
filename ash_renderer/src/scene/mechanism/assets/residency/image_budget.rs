//! 贴图预算段：预算为 0 直接早退并解除全部降级锁；超支时优先把远处可流送贴图降级到
//! 低清尾部 Mip（显存立降 93%+、永不退回纯白图），仅不可流送贴图才走整张淘汰兜底；
//! 预算有余量时按距离由近到远自动解锁升回全高清 Mip 0。

use std::collections::{HashMap, HashSet};

use bevy::{pbr::StandardMaterial, prelude::*};

use crate::{
    render::{ImageCache, ImageMipInfo},
    scene::mechanism::assets::{
        asset_events::{material_texture_slots, AssetRetirements},
        instance_ledger::InstanceLedger,
    },
};

use super::{
    image_mip_demand::{estimated_mip_bytes, ImageMipDemand},
    lod_demand::EjectCooldown,
    residency_settings::ResidencySettings,
    residency_stats::ResidencyStats,
};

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
        std_materials: &Assets<StandardMaterial>,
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
            // 第一阶段：优先把远处可流送 BCn 贴图降级到低清尾部 Mip，消灭白图回退
            let mut stream_candidates: Vec<(AssetId<Image>, f32, u64, ImageMipInfo)> = image_groups
                .iter()
                .filter_map(|(id, (dist, _))| {
                    let gpu = image_cache.image(*id)?;
                    let info = image_cache.mip_info(*id)?;
                    if !info.streamable() {
                        return None;
                    }
                    let pinned = self.mip_demand.pinned_base_mip(*id).unwrap_or(0);
                    if pinned >= info.tail_base_mip {
                        return None;
                    }
                    Some((*id, *dist, gpu.alloc_bytes(), info))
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
                let prev_target = self.mip_demand.pinned_base_mip(id).unwrap_or(0);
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

            // 第二阶段（兜底）：仅在不可流送贴图或极小预算连低清尾部都超支时才淘汰非流送图
            if effective_used > budget {
                let mut fallback_candidates: Vec<(AssetId<Image>, f32, u64)> = image_groups
                    .iter()
                    .filter_map(|(id, (dist, _))| {
                        let gpu = image_cache.image(*id)?;
                        let info = image_cache.mip_info(*id)?;
                        if info.streamable() {
                            return None;
                        }
                        Some((*id, *dist, gpu.alloc_bytes()))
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
                    if image_groups[&id]
                        .1
                        .iter()
                        .any(|r| requested_rows.contains(r))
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
            for (id, _dist, cur_bytes, info) in upgrade_candidates {
                if self.cooldown.images.contains_key(&id) {
                    continue;
                }
                let pinned = self.mip_demand.pinned_base_mip(id).unwrap_or(0);
                let cur_est = estimated_mip_bytes(cur_bytes, info.resident_base_mip, pinned);
                let full_est = estimated_mip_bytes(cur_bytes, info.resident_base_mip, 0);
                let delta = full_est.saturating_sub(cur_est);
                if effective_used.saturating_add(delta) <= budget {
                    self.mip_demand.release(id);
                    effective_used = effective_used.saturating_add(delta);
                }
            }

            // 仍缺席的非流送/被淘汰贴图按原半径规则重请求
            for (id, (dist, rows)) in &image_groups {
                if *dist <= self.settings.request_radius
                    && image_cache.resident(*id).is_none()
                    && !self.cooldown.images.contains_key(id)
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
    std_materials: &Assets<StandardMaterial>,
    cam_pos: Vec3,
) -> HashMap<AssetId<Image>, (f32, Vec<Entity>)> {
    let mut mat_dist: HashMap<AssetId<StandardMaterial>, (f32, Vec<Entity>)> = HashMap::new();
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
