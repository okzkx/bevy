//! 贴图预算段：预算为 0 直接早退；超支按距离由远到近淘汰贴图；预算内按半径请求缺席贴图。

use std::collections::{HashMap, HashSet};

use bevy::{pbr::StandardMaterial, prelude::*};

use crate::{
    render::ImageCache,
    scene::mechanism::assets::{
        asset_events::{material_texture_slots, AssetRetirements},
        instance_ledger::InstanceLedger,
    },
};

use super::{
    lod_demand::EjectCooldown, residency_settings::ResidencySettings,
    residency_stats::ResidencyStats,
};

/// 贴图预算段执行器：按预算决定淘汰或重请求，跳过本 tick 已置脏的行防止同帧拉锯。
pub(super) struct ImageBudgetPass<'a> {
    pub settings: &'a ResidencySettings,
    pub stats: &'a mut ResidencyStats,
    pub cooldown: &'a mut EjectCooldown,
    pub ledger: &'a mut InstanceLedger,
    pub retirements: &'a mut AssetRetirements,
}

impl ImageBudgetPass<'_> {
    pub(super) fn run(
        &mut self,
        image_cache: &ImageCache,
        std_materials: &Assets<StandardMaterial>,
        cam_pos: Vec3,
        requested_rows: &HashSet<Entity>,
        mut used_image: u64,
    ) {
        let budget = self.settings.budget_image_bytes;
        self.stats.over_budget_image = false;
        self.stats.used_image_bytes = used_image;
        if budget == 0 {
            return;
        }
        let image_groups = collect_image_groups(self.ledger, std_materials, cam_pos);
        let mut over_budget_image = false;
        let mut image_request: Vec<Entity> = Vec::new();
        if used_image > budget {
            let mut candidates: Vec<(AssetId<Image>, f32, u64)> = image_groups
                .iter()
                .filter_map(|(id, (dist, _))| {
                    let bytes = image_cache.image(*id).map(|g| g.alloc_bytes())?;
                    Some((*id, *dist, bytes))
                })
                .collect();
            candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
            for (id, _dist, bytes) in candidates {
                if used_image <= budget {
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
                used_image = used_image.saturating_sub(bytes);
            }
            over_budget_image = used_image > budget;
        } else {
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
