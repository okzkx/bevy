//! 屏幕空间反射时域历史账本（纯 CPU 状态，仅在 `queue_submit` 成功后推进）。

use bevy::math::{Mat4, Quat, Vec3};

use ash_render_core::core::device::context::MAX_FRAMES_IN_FLIGHT;

/// 纯 CPU 时域历史账本：跟踪每帧槽的奇偶、上一帧投影矩阵、抖动帧号、相机位姿与新鲜槽位。
pub(crate) struct HistoryLedger {
    parity: [usize; MAX_FRAMES_IN_FLIGHT],
    prev_view_proj: [Mat4; MAX_FRAMES_IN_FLIGHT],
    frame_no: u32,
    prev_pose: [Option<(Vec3, Quat)>; MAX_FRAMES_IN_FLIGHT],
    written_slot: Option<usize>,
}

impl Default for HistoryLedger {
    fn default() -> Self {
        Self {
            parity: [0; MAX_FRAMES_IN_FLIGHT],
            prev_view_proj: [Mat4::IDENTITY; MAX_FRAMES_IN_FLIGHT],
            frame_no: 0,
            prev_pose: [None; MAX_FRAMES_IN_FLIGHT],
            written_slot: None,
        }
    }
}

impl HistoryLedger {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn frame_state(&self, slot: usize) -> (usize, Mat4, u32) {
        (self.parity[slot], self.prev_view_proj[slot], self.frame_no)
    }

    pub(crate) fn prev_pose(&self, slot: usize) -> Option<(Vec3, Quat)> {
        self.prev_pose[slot]
    }

    pub(crate) fn written_slot(&self) -> Option<usize> {
        self.written_slot
    }

    /// 仅在 `queue_submit` 成功后调用：翻转奇偶、登记上一帧投影/位姿并发布新鲜槽位。
    pub(crate) fn on_submitted(
        &mut self,
        slot: usize,
        view_proj: Mat4,
        camera: Option<(Vec3, Quat)>,
    ) {
        self.parity[slot] ^= 1;
        self.prev_view_proj[slot] = view_proj;
        self.frame_no = self.frame_no.wrapping_add(1);
        self.prev_pose[slot] = camera;
        self.written_slot = Some(slot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_ledger_advances_only_on_submitted_and_resets_cleanly() {
        let mut ledger = HistoryLedger::default();
        assert_eq!(ledger.written_slot(), None);
        assert_eq!(ledger.frame_state(0), (0, Mat4::IDENTITY, 0));

        let m = Mat4::from_scale(Vec3::splat(2.0));
        let pose = Some((Vec3::new(1.0, 2.0, 3.0), Quat::IDENTITY));
        ledger.on_submitted(0, m, pose);
        assert_eq!(ledger.written_slot(), Some(0));
        assert_eq!(ledger.frame_state(0), (1, m, 1));
        assert_eq!(ledger.prev_pose(0), pose);
        assert_eq!(ledger.frame_state(1), (0, Mat4::IDENTITY, 1));

        ledger.reset();
        assert_eq!(ledger.written_slot(), None);
        assert_eq!(ledger.frame_state(0), (0, Mat4::IDENTITY, 0));
        assert_eq!(ledger.prev_pose(0), None);
    }
}
