//! 驻留管理器的跨帧状态资源：LOD 需求位图、GPU 缺口快照、淘汰冷却表与全静早退门控键。

use std::collections::HashMap;

use bevy::prelude::*;

use ash_render_core::MAX_LOD_LEVELS;

use super::residency_settings::GapMode;

pub(super) const LEVELS: usize = MAX_LOD_LEVELS as usize;
/// 保底档位（组尾档，即最粗变体）。
pub(super) const FLOOR_LEVEL: usize = LEVELS - 1;

/// 需求档位图：`residency_tick` 在 Last 发布，flush 同帧盘点时消费。
/// 键缺席表示该组不过滤；管理器关闭时全常驻。
#[derive(Resource, Default)]
pub struct LodDemand {
    /// 过滤激活（floor_anchor ∧ 管理器 active）——false 时 levels 清空。
    pub active: bool,
    /// 基准身份 → 需求档位位图（bit L = level L 本帧需求；保底档位恒置位）。
    pub levels: HashMap<AssetId<Mesh>, u32>,
}

/// GPU 缺口快照：帧循环在 fence 纪律内读缺口标记环（本帧槽 = 两帧前
/// compute 输出）采样——`residency_tick` 与 BRP census 的读数源。tick 挂 Last
/// 在帧提交之后，直读环会与在飞 compute 写竞争，故采样收口在帧起。
#[derive(Resource, Default)]
pub struct GapSnapshot {
    /// 采样覆盖的槽上界（= 采样帧的实例槽 bump bound）。
    pub bound: u32,
    /// 逐槽缺口位图（bit L = 该槽选中档 L 未驻留；索引 = 实例槽号）。
    pub bits: Vec<u32>,
}

impl GapSnapshot {
    /// 快照中是否存在非零缺口位图。
    #[must_use]
    pub fn has_gaps(&self) -> bool {
        self.bits.iter().any(|&b| b != 0)
    }
}

/// 缺口位图 → 请求身份集（纯函数）：逐置位档位映射到该组对应档位资产身份
///（level 0 = 基准；越界位忽略——环内容异常不放大）。调用方做驻留复核/冷却/裁决。
#[must_use]
pub(super) fn gap_asset_ids(
    bits: u32,
    levels: &[Option<Handle<Mesh>>; LEVELS],
    base: AssetId<Mesh>,
) -> Vec<AssetId<Mesh>> {
    let mut out = Vec::new();
    for (level, handle) in levels.iter().enumerate() {
        if bits >> level & 1 == 0 {
            continue;
        }
        out.push(handle.as_ref().map_or(base, Handle::id));
    }
    out
}

/// 逐档驻留与缺席判定（纯函数，同时服务 `lod_pass` 与单测）：
/// - `resident_variants`：level 1..LEVELS 中所有已驻留变体条数（不依赖 `needed`，细粒度关也如实计数）；
/// - `any_needed_ready`：是否存在 `needed[level] == true`、未驻留且不在冷却窗内的档位（涵盖 level 0..LEVELS）。
pub(super) fn evaluate_lod_levels(
    needed: &[bool; LEVELS],
    group_levels: &[Option<Handle<Mesh>>; LEVELS],
    is_resident: impl Fn(AssetId<Mesh>) -> bool,
    is_cooling: impl Fn(AssetId<Mesh>) -> bool,
) -> (usize, bool) {
    let mut resident_variants = 0usize;
    let mut any_needed_ready = false;
    for (level, handle) in group_levels.iter().enumerate() {
        let Some(handle) = handle else {
            continue;
        };
        let level_id = handle.id();
        let resident = is_resident(level_id);
        if resident && level != 0 {
            resident_variants += 1;
        }
        if needed[level] && !resident && !is_cooling(level_id) {
            any_needed_ready = true;
        }
    }
    (resident_variants, any_needed_ready)
}

/// 缺口请求就绪判定（纯函数）：缺口点名的档位中是否存在未驻留且不在冷却窗内的身份。
pub(super) fn has_ready_gap_asset(
    bits: u32,
    levels: &[Option<Handle<Mesh>>; LEVELS],
    base: AssetId<Mesh>,
    is_resident: impl Fn(AssetId<Mesh>) -> bool,
    is_cooling: impl Fn(AssetId<Mesh>) -> bool,
) -> bool {
    gap_asset_ids(bits, levels, base)
        .into_iter()
        .any(|id| !is_resident(id) && !is_cooling(id))
}

/// 全静早退的判定键：tick 输出的全部决定量——机位/投影（view_proj 一并覆盖
/// FOV/宽高比变化）、屏尺寸、LOD 判据、管理器预算/半径/开关、当前驻留字节、
/// 账本变换/删行累计与 LOD 组代际。浮点量按位比较（NaN 永不相等，非数参数不会早退）。
/// 键全同 ∧ 账本无脏 ∧ 缺口全零 ∧ 冷却为空 = 本 tick 输出与上 tick 逐字段相同。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TickGateKey {
    pub view_proj: Mat4,
    pub extent: [u32; 2],
    pub threshold_bits: u32,
    pub hysteresis_bits: u32,
    pub budget_mesh_bytes: u64,
    pub budget_image_bytes: u64,
    pub used_mesh_bytes: u64,
    pub used_image_bytes: u64,
    pub request_radius_bits: u32,
    pub fine_grained: bool,
    pub floor_anchor: bool,
    pub gap_mode: GapMode,
    pub transform_updates_total: u64,
    pub removed_rows_total: u64,
    pub lod_generation: u64,
}

/// 按 mesh 与贴图身份分别记录剩余冷却帧数。
#[derive(Resource, Default)]
pub(super) struct EjectCooldown {
    pub meshes: HashMap<AssetId<Mesh>, u32>,
    pub images: HashMap<AssetId<Image>, u32>,
}

impl EjectCooldown {
    /// 递减剩余帧数，并移除已到期的冷却项。
    pub(super) fn tick(&mut self) {
        count_down(&mut self.meshes);
        count_down(&mut self.images);
    }
}

fn count_down<K>(frames_left: &mut HashMap<K, u32>) {
    frames_left.retain(|_, frames| {
        *frames = frames.saturating_sub(1);
        *frames > 0
    });
}

#[cfg(test)]
mod tests {
    use super::{
        evaluate_lod_levels, gap_asset_ids, has_ready_gap_asset, GapMode, GapSnapshot,
        TickGateKey, LEVELS, MAX_LOD_LEVELS,
    };
    use bevy::prelude::*;

    fn sample_gate_key(gap_mode: GapMode) -> TickGateKey {
        TickGateKey {
            view_proj: Mat4::IDENTITY,
            extent: [1280, 720],
            threshold_bits: 64.0_f32.to_bits(),
            hysteresis_bits: 0.25_f32.to_bits(),
            budget_mesh_bytes: 1_000_000,
            budget_image_bytes: 0,
            used_mesh_bytes: 500_000,
            used_image_bytes: 0,
            request_radius_bits: 40.0_f32.to_bits(),
            fine_grained: true,
            floor_anchor: false,
            gap_mode,
            transform_updates_total: 0,
            removed_rows_total: 0,
            lod_generation: 0,
        }
    }

    #[test]
    fn gap_asset_ids_unpack() {
        let mut meshes = Assets::<Mesh>::default();
        let sphere = || Sphere::new(0.5).mesh().ico(1).expect("细分上限内不失败");
        let handles: Vec<Handle<Mesh>> =
            (0..MAX_LOD_LEVELS).map(|_| meshes.add(sphere())).collect();
        let mut levels: [Option<Handle<Mesh>>; MAX_LOD_LEVELS as usize] = Default::default();
        for (i, h) in handles.iter().enumerate() {
            levels[i] = Some(h.clone());
        }
        let base = handles[0].id();
        assert!(gap_asset_ids(0, &levels, base).is_empty(), "零位图 = 无缺口");
        let ids = gap_asset_ids(0b1001, &levels, base);
        assert_eq!(ids, vec![base, handles[3].id()], "bit0 与 bit3 → 基准与保底");
        let only_inrange = gap_asset_ids(u32::MAX, &levels, base);
        assert_eq!(only_inrange.len(), MAX_LOD_LEVELS as usize);
    }

    #[test]
    fn gap_modes_have_distinct_gate_keys() {
        assert!(sample_gate_key(GapMode::GpuOnly) != sample_gate_key(GapMode::Merged));
        assert!(sample_gate_key(GapMode::Off) != sample_gate_key(GapMode::GpuOnly));
    }

    #[test]
    fn tick_gate_key_reacts_to_residency_ledger_and_lod_changes() {
        let base = sample_gate_key(GapMode::Off);
        assert_ne!(
            base,
            TickGateKey {
                used_mesh_bytes: base.used_mesh_bytes + 1,
                ..base.clone()
            }
        );
        assert_ne!(
            base,
            TickGateKey {
                used_image_bytes: 128,
                ..base.clone()
            }
        );
        assert_ne!(
            base,
            TickGateKey {
                transform_updates_total: 1,
                ..base.clone()
            }
        );
        assert_ne!(
            base,
            TickGateKey {
                removed_rows_total: 1,
                ..base.clone()
            }
        );
        assert_ne!(
            base,
            TickGateKey {
                lod_generation: 1,
                ..base.clone()
            }
        );
    }

    #[test]
    fn gap_snapshot_has_gaps_detects_nonzero_slot() {
        let mut snap = GapSnapshot::default();
        assert!(!snap.has_gaps());
        snap.bits = vec![0, 0, 0];
        assert!(!snap.has_gaps());
        snap.bits[2] = 0b10;
        assert!(snap.has_gaps());
    }

    #[test]
    fn lod_levels_respect_per_variant_cooldown_and_count_all_resident_variants() {
        let mut meshes = Assets::<Mesh>::default();
        let sphere = || Sphere::new(0.5).mesh().ico(1).expect("细分上限内不失败");
        let handles: Vec<Handle<Mesh>> = (0..LEVELS).map(|_| meshes.add(sphere())).collect();
        let mut levels: [Option<Handle<Mesh>>; LEVELS] = Default::default();
        for (i, h) in handles.iter().enumerate() {
            levels[i] = Some(h.clone());
        }
        let (l0, l1, l2, l3) = (
            handles[0].id(),
            handles[1].id(),
            handles[2].id(),
            handles[3].id(),
        );
        let needed = [true, false, true, false];
        let (resident_variants, any_needed_ready) = evaluate_lod_levels(
            &needed,
            &levels,
            |id| id == l0 || id == l1 || id == l3,
            |id| id == l2,
        );
        assert_eq!(resident_variants, 2);
        assert!(!any_needed_ready);
        assert!(!has_ready_gap_asset(
            1 << 2,
            &levels,
            l0,
            |id| id == l0 || id == l1 || id == l3,
            |id| id == l2,
        ));

        let (_, ready_after_cooldown) = evaluate_lod_levels(
            &needed,
            &levels,
            |id| id == l0 || id == l1 || id == l3,
            |_| false,
        );
        assert!(ready_after_cooldown);
        assert!(has_ready_gap_asset(
            1 << 2,
            &levels,
            l0,
            |id| id == l0 || id == l1 || id == l3,
            |_| false,
        ));
    }
}
