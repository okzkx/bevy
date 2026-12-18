//! DrawList 增量组装与（可选）对照校验：触发账本组装缓存重估，或跑一遍全量参照
//! 逐字段比对。只产出"哪些行可绘"的结论，不碰任何 GPU 环。

use bevy::asset::AssetId;
use std::collections::BTreeSet;

use crate::common::material::AshMaterial;
use crate::scene::{DrawListVerify, InstanceLedger};

use super::DrawabilitySources;

/// 组装 DrawList（增量）：触发账本组装缓存重估，产物经 `ledger.assembly_view()`
/// 供帧循环只读。行集不变帧零走访，变更帧成本 O(重估行)。
pub(crate) fn assemble_update(ledger: &mut InstanceLedger, sources: DrawabilitySources) {
    ledger.assembly_update(
        &mut sources.eval(),
        sources.floor_anchor,
        sources.lod_groups.generation(),
    );
}

impl DrawListVerify {
    /// 对照模式逐帧比对：开关关着直接返回；开着跑全量参照 vs 增量缓存
    /// （槽号列表、暂缓数、材质集、透明行数）逐字段比对，不一致只记进
    /// 账面，不中断渲染、不驱动绘制。
    pub(crate) fn verify_assembly(&mut self, ledger: &InstanceLedger, sources: DrawabilitySources) {
        if !self.enabled {
            return;
        }
        let pending_rows = ledger.assembly_pending();
        let (ref_slots, ref_materials, ref_pending, ref_alpha) =
            assemble_reference(ledger, sources);
        let view = ledger.assembly_view();
        self.frames_compared_total += 1;
        let mut mismatch: Option<String> = None;
        if view.slots != ref_slots.as_slice() {
            let first_diff = view
                .slots
                .iter()
                .zip(ref_slots.iter())
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| view.slots.len().min(ref_slots.len()));
            mismatch = Some(format!(
                "槽号列表不一致（增量 {} 行 vs 全量 {} 行，首差异位 {first_diff}）",
                view.slots.len(),
                ref_slots.len(),
            ));
        } else if pending_rows != ref_pending {
            mismatch = Some(format!(
                "暂缓行数不一致（增量 {pending_rows} vs 全量 {ref_pending}）"
            ));
        } else {
            let mut inc_mats = view.materials.to_vec();
            inc_mats.sort_unstable();
            let ref_mats: Vec<_> = ref_materials.into_iter().collect();
            if inc_mats != ref_mats {
                mismatch = Some(format!(
                    "材质集不一致（增量 {} 个 vs 全量 {} 个）",
                    inc_mats.len(),
                    ref_mats.len(),
                ));
            } else if view.alpha_override != ref_alpha {
                mismatch = Some(format!(
                    "透明行数不一致（增量 {} vs 全量 {ref_alpha}）",
                    view.alpha_override,
                ));
            }
        }
        if let Some(m) = mismatch {
            self.mismatches_total += 1;
            self.last_mismatch = Some(m);
        }
    }
}

/// 全量参照走访：与增量缓存同判定的 O(账本行) 枚举，只进比对不进绘制。
/// 返回（槽号列表 Entity 序，去重材质身份，暂缓行数，透明行数）。
fn assemble_reference(
    ledger: &InstanceLedger,
    sources: DrawabilitySources,
) -> (Vec<u32>, BTreeSet<AssetId<AshMaterial>>, usize, usize) {
    let mut eval = sources.eval();
    let mut slots = Vec::with_capacity(ledger.len());
    let mut pending_rows = 0usize;
    let mut alpha_override = 0usize;
    let mut materials = BTreeSet::new();
    for (_entity, row) in ledger.rows() {
        match eval(row) {
            Some((slot, mat, alpha)) => {
                if alpha {
                    alpha_override += 1;
                }
                materials.insert(mat);
                slots.push(slot);
            }
            None => pending_rows += 1,
        }
    }
    (slots, materials, pending_rows, alpha_override)
}
