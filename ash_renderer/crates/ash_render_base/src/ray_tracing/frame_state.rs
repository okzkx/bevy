//! 跨帧 TLAS 构建状态机与调试段追踪裁决（每帧槽独立跟踪已构建版本，静态场景零重复构建）。

use ash_render_core::core::device::context::MAX_FRAMES_IN_FLIGHT;
use ash_render_core::stats::prepared::SegmentOutcome;

use super::ray_tracing_gpu::TlasDirtyHint;
use super::resources::TlasBuildMode;

/// `RayTracingFrameState::decide_tlas_mode` 的帧级判定输入。
#[derive(Clone, Copy)]
pub(super) struct TlasDecisionInput {
    pub(super) slot: usize,
    pub(super) instance_count: u32,
    pub(super) blas_pending: usize,
    pub(super) blas_generation: u64,
    pub(super) tlas_generation: u64,
    pub(super) dirty_hint: TlasDirtyHint,
    pub(super) dirty_models_empty: bool,
}

/// 跨帧 TLAS 构建与 BLAS 地址表同步状态机（逐帧槽独立追踪，避免跨槽写读竞态）。
pub(super) struct RayTracingFrameState {
    slot_blas_addr_version: [(u64, u64); MAX_FRAMES_IN_FLIGHT],
    scene_epoch: u64,
    full_epoch: u64,
    slot_built: [bool; MAX_FRAMES_IN_FLIGHT],
    slot_scene_epoch: [u64; MAX_FRAMES_IN_FLIGHT],
    slot_full_epoch: [u64; MAX_FRAMES_IN_FLIGHT],
    slot_blas_generation: [u64; MAX_FRAMES_IN_FLIGHT],
    slot_tlas_generation: [u64; MAX_FRAMES_IN_FLIGHT],
    slot_instance_count: [u32; MAX_FRAMES_IN_FLIGHT],
    slot_mask_alpha_test: [bool; MAX_FRAMES_IN_FLIGHT],
}

impl Default for RayTracingFrameState {
    fn default() -> Self {
        Self {
            slot_blas_addr_version: [(u64::MAX, u64::MAX); MAX_FRAMES_IN_FLIGHT],
            scene_epoch: 1,
            full_epoch: 1,
            slot_built: [false; MAX_FRAMES_IN_FLIGHT],
            slot_scene_epoch: [0; MAX_FRAMES_IN_FLIGHT],
            slot_full_epoch: [0; MAX_FRAMES_IN_FLIGHT],
            slot_blas_generation: [u64::MAX; MAX_FRAMES_IN_FLIGHT],
            slot_tlas_generation: [u64::MAX; MAX_FRAMES_IN_FLIGHT],
            slot_instance_count: [0; MAX_FRAMES_IN_FLIGHT],
            slot_mask_alpha_test: [false; MAX_FRAMES_IN_FLIGHT],
        }
    }
}

impl RayTracingFrameState {
    /// 指定帧槽是否已有可复用的已构建 TLAS。
    #[must_use]
    pub(super) fn is_slot_built(&self, slot: usize) -> bool {
        self.slot_built[slot]
    }

    /// 失效全部帧槽的 TLAS 已构建标记（描述符未就绪或缺少输入缓冲时强制后续全量重建）。
    pub(super) fn invalidate_slots(&mut self) {
        self.slot_built = [false; MAX_FRAMES_IN_FLIGHT];
    }

    /// 指定帧槽的 BLAS 地址表是否相对 `(blas_generation, lod_generation)` 过期。
    #[must_use]
    pub(super) fn blas_addresses_stale(
        &self,
        slot: usize,
        blas_generation: u64,
        lod_generation: u64,
    ) -> bool {
        self.slot_blas_addr_version[slot] != (blas_generation, lod_generation)
    }

    /// 标记指定帧槽的 BLAS 地址表已同步至 `(blas_generation, lod_generation)`。
    pub(super) fn mark_blas_addresses_synced(
        &mut self,
        slot: usize,
        blas_generation: u64,
        lod_generation: u64,
    ) {
        self.slot_blas_addr_version[slot] = (blas_generation, lod_generation);
    }

    /// 推进场景代际并裁决本槽 TLAS 构建模式（`None` = 静态复用或空场，`Build` / `Update`）。
    pub(super) fn decide_tlas_mode(&mut self, query: TlasDecisionInput) -> Option<TlasBuildMode> {
        let changed = !query.dirty_hint.scene_clean || !query.dirty_models_empty;
        if changed {
            self.scene_epoch = self.scene_epoch.wrapping_add(1);
            if !query.dirty_hint.model_only || query.dirty_hint.lod_pending {
                self.full_epoch = self.scene_epoch;
            }
        }
        if query.instance_count == 0 {
            return None;
        }
        let slot = query.slot;
        let need_full_build = !self.slot_built[slot]
            || query.blas_pending > 0
            || query.blas_generation != self.slot_blas_generation[slot]
            || query.tlas_generation != self.slot_tlas_generation[slot]
            || query.instance_count != self.slot_instance_count[slot]
            || query.dirty_hint.mask_alpha_test != self.slot_mask_alpha_test[slot]
            || self.slot_full_epoch[slot] != self.full_epoch;
        if need_full_build {
            self.slot_built[slot] = true;
            self.slot_scene_epoch[slot] = self.scene_epoch;
            self.slot_full_epoch[slot] = self.full_epoch;
            self.slot_blas_generation[slot] = query.blas_generation;
            self.slot_tlas_generation[slot] = query.tlas_generation;
            self.slot_instance_count[slot] = query.instance_count;
            self.slot_mask_alpha_test[slot] = query.dirty_hint.mask_alpha_test;
            return Some(TlasBuildMode::Build);
        }
        if self.slot_scene_epoch[slot] != self.scene_epoch {
            self.slot_scene_epoch[slot] = self.scene_epoch;
            return Some(TlasBuildMode::Update);
        }
        None
    }
}

/// 调试视图段的追踪结果裁决（空场或未分配时不误报 `Recorded`）。
pub(super) fn debug_segment_outcome(debug_enabled: bool, debug_recorded: bool) -> SegmentOutcome {
    if !debug_enabled {
        SegmentOutcome::Disabled("RayTracingSettings.debug=false")
    } else if debug_recorded {
        SegmentOutcome::Recorded
    } else {
        SegmentOutcome::AutoSkipped("空场")
    }
}

#[cfg(test)]
mod tests {
    use super::{debug_segment_outcome, RayTracingFrameState, TlasDecisionInput};
    use crate::ray_tracing::ray_tracing_gpu::TlasDirtyHint;
    use crate::ray_tracing::resources::TlasBuildMode;
    use ash_render_core::stats::prepared::SegmentOutcome;

    fn query(
        slot: usize,
        instance_count: u32,
        blas_generation: u64,
        dirty_hint: TlasDirtyHint,
        dirty_models_empty: bool,
    ) -> TlasDecisionInput {
        TlasDecisionInput {
            slot,
            instance_count,
            blas_pending: 0,
            blas_generation,
            tlas_generation: 0,
            dirty_hint,
            dirty_models_empty,
        }
    }

    #[test]
    fn empty_scene_with_debug_enabled_reports_auto_skipped_not_recorded() {
        assert_eq!(
            debug_segment_outcome(false, false),
            SegmentOutcome::Disabled("RayTracingSettings.debug=false")
        );
        assert_eq!(
            debug_segment_outcome(true, false),
            SegmentOutcome::AutoSkipped("空场")
        );
        assert_eq!(debug_segment_outcome(true, true), SegmentOutcome::Recorded);
    }

    #[test]
    fn tlas_state_reuses_static_scene_and_refits_model_only_changes() {
        let mut state = RayTracingFrameState::default();
        let clean = TlasDirtyHint {
            scene_clean: true,
            model_only: false,
            lod_pending: false,
            mask_alpha_test: true,
        };
        assert_eq!(state.decide_tlas_mode(query(0, 0, 0, clean, true)), None);
        assert_eq!(
            state.decide_tlas_mode(query(0, 10, 1, clean, true)),
            Some(TlasBuildMode::Build)
        );
        assert_eq!(
            state.decide_tlas_mode(query(1, 10, 1, clean, true)),
            Some(TlasBuildMode::Build)
        );
        assert_eq!(state.decide_tlas_mode(query(0, 10, 1, clean, true)), None);
        let moved = TlasDirtyHint {
            scene_clean: false,
            model_only: true,
            lod_pending: false,
            mask_alpha_test: true,
        };
        assert_eq!(
            state.decide_tlas_mode(query(0, 10, 1, moved, false)),
            Some(TlasBuildMode::Update)
        );
        assert_eq!(
            state.decide_tlas_mode(query(1, 10, 1, clean, true)),
            Some(TlasBuildMode::Update)
        );
        let mask_flipped = TlasDirtyHint {
            mask_alpha_test: false,
            ..clean
        };
        assert_eq!(
            state.decide_tlas_mode(query(0, 10, 1, mask_flipped, true)),
            Some(TlasBuildMode::Build)
        );

        // 整体复位或失效槽位后，静态场景重开必须强制全量重建并重新同步 BLAS 地址表
        state.mark_blas_addresses_synced(0, 1, 0);
        state = RayTracingFrameState::default();
        assert!(state.blas_addresses_stale(0, 1, 0));
        assert!(!state.is_slot_built(0));
        assert_eq!(
            state.decide_tlas_mode(query(0, 10, 1, clean, true)),
            Some(TlasBuildMode::Build)
        );
    }

    #[test]
    fn blas_address_sync_tracks_each_flight_slot_independently() {
        let mut state = RayTracingFrameState::default();
        assert!(state.blas_addresses_stale(0, 0, 0));
        assert!(state.blas_addresses_stale(1, 0, 0));

        state.mark_blas_addresses_synced(0, 0, 0);
        assert!(!state.blas_addresses_stale(0, 0, 0));
        assert!(state.blas_addresses_stale(1, 0, 0));

        state.mark_blas_addresses_synced(1, 0, 0);
        assert!(!state.blas_addresses_stale(0, 0, 0));
        assert!(!state.blas_addresses_stale(1, 0, 0));

        assert!(state.blas_addresses_stale(0, 1, 0));
        assert!(state.blas_addresses_stale(1, 1, 0));
        state.mark_blas_addresses_synced(0, 1, 0);
        assert!(!state.blas_addresses_stale(0, 1, 0));
        assert!(state.blas_addresses_stale(1, 1, 0));

        state.mark_blas_addresses_synced(1, 1, 0);
        assert!(state.blas_addresses_stale(0, 1, 1));
        assert!(state.blas_addresses_stale(1, 1, 1));
    }
}
