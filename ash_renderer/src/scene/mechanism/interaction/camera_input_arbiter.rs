//! 输入接收端优先级仲裁器（[`CameraInputArbiter`]）：维护“本地键鼠 > Remote”仲裁状态、冷却计时与中键归属。

use bevy::prelude::Resource;

use super::camera_motion_settings::{CameraDragKind, CameraInputSource, MiddleButtonOwner};
use super::remote_mouse_feed::RemoteFrameInput;

/// 输入接收端优先级仲裁器：维护“本地键鼠 > Remote”仲裁状态、冷却计时与中键归属。
#[derive(Resource, Default, Debug, Clone)]
pub struct CameraInputArbiter {
    /// 当前生效的输入来源（供 UI 与 BRP `camera_get` 观测）。
    pub active_source: CameraInputSource,
    /// 本地活跃优先权的剩余冷却秒数（> 0 时压制 Remote）。
    pub local_hold_remaining: f32,
    /// 当前是否正处于本地相机拖拽中。
    pub local_dragging: bool,
    /// 当前正在进行的拖拽种类（`None` = 未拖拽）。
    pub dragging_kind: Option<CameraDragKind>,
    /// 最近一帧仲裁后的 Remote 虚拟输入快照（供同帧运行的日光控制读取）。
    pub(super) frame_remote: RemoteFrameInput,
    /// 本帧仲裁结果是否允许 Remote 驱动输入控制（`!is_local_active()`）。
    pub(super) allow_remote_this_frame: bool,
    /// 中键按下瞬间锁定的归属方（在 `camera_control` 与 `light_control` 之间共享）。
    pub(super) middle_owner: Option<MiddleButtonOwner>,
}

impl CameraInputArbiter {
    /// 本地键鼠当前是否持有优先权（正在本地拖拽或冷却窗尚未过期）。
    pub fn is_local_active(&self) -> bool {
        self.local_dragging || self.local_hold_remaining > 0.0
    }

    /// 推进一帧仲裁状态：检测到任何本地键鼠活动即刷新持有计时，压制 Remote。
    pub fn advance(
        &mut self,
        dt: f32,
        local_activity: bool,
        local_dragging: bool,
        remote_activity: bool,
        hold_secs: f32,
    ) -> CameraInputSource {
        self.local_dragging = local_dragging;
        if local_activity || local_dragging {
            self.local_hold_remaining = hold_secs.max(0.0);
        } else {
            self.local_hold_remaining = (self.local_hold_remaining - dt.max(0.0)).max(0.0);
        }

        if self.is_local_active() {
            self.allow_remote_this_frame = false;
            self.active_source = CameraInputSource::Local;
        } else {
            self.allow_remote_this_frame = true;
            self.active_source = if remote_activity {
                CameraInputSource::Remote
            } else {
                CameraInputSource::Idle
            };
        }
        self.active_source
    }

    /// 记录一次未被压制的 Remote 直接命令（如 `set_camera`），仅用于状态展示。
    pub fn note_remote_command(&mut self) {
        if !self.is_local_active() {
            self.active_source = CameraInputSource::Remote;
        }
    }

    /// 失焦或窗口不可交互时清空拖拽态与中键归属。
    pub fn reset_sessions(&mut self) {
        self.local_dragging = false;
        self.dragging_kind = None;
        self.middle_owner = None;
        self.frame_remote = RemoteFrameInput::default();
    }
}

#[cfg(test)]
mod tests {
    use super::{CameraInputArbiter, CameraInputSource};

    #[test]
    fn arbiter_prioritizes_local_over_remote_until_cooldown_expires() {
        let mut arbiter = CameraInputArbiter::default();
        assert_eq!(
            arbiter.advance(0.016, false, false, true, 0.5),
            CameraInputSource::Remote
        );
        assert!(arbiter.allow_remote_this_frame);

        assert_eq!(
            arbiter.advance(0.016, true, false, true, 0.5),
            CameraInputSource::Local
        );
        assert!(!arbiter.allow_remote_this_frame);
        assert!(arbiter.is_local_active());

        assert_eq!(
            arbiter.advance(0.3, false, false, true, 0.5),
            CameraInputSource::Local
        );
        assert!(!arbiter.allow_remote_this_frame);

        assert_eq!(
            arbiter.advance(0.25, false, false, true, 0.5),
            CameraInputSource::Remote
        );
        assert!(arbiter.allow_remote_this_frame);
    }
}
