//! 跨帧原始增量拖拽会话（[`DragSession`]）与单帧指针门控上下文（[`FramePointerContext`]）。
//! 相机控制与日光控制共用；拖出窗口或滑过 UI 面板不中断，松键或失焦即归零。

use bevy::{
    input::{mouse::MouseButton, ButtonInput},
    math::Vec2,
};

use super::camera_motion_settings::CameraInputSource;
use super::remote_mouse_feed::RemoteFrameInput;

/// 单帧拖拽会话推进所需的只读指针上下文（消除多参签名，集中表达焦点/UI/仲裁门控）。
pub(super) struct FramePointerContext<'a> {
    pub mouse: &'a ButtonInput<MouseButton>,
    pub remote: &'a RemoteFrameInput,
    pub focused: bool,
    pub over_ui: bool,
    pub allow_remote: bool,
    pub local_motion: Vec2,
}

/// 基于原始增量的跨帧拖拽会话：记录激活源与起点门结果，不依赖光标位置帧差。
#[derive(Default, Debug, Clone, Copy)]
pub(super) struct DragSession {
    source: CameraInputSource,
}

impl DragSession {
    /// 当前是否处于拖拽中。
    pub(super) fn is_active(&self) -> bool {
        self.source != CameraInputSource::Idle
    }

    /// 当前会话是否由本地物理鼠标发起。
    pub(super) fn is_local(&self) -> bool {
        self.source == CameraInputSource::Local
    }

    /// 立即结束会话（失焦、窗口最小化或归属被本地抢占时调用）。
    pub(super) fn reset(&mut self) {
        self.source = CameraInputSource::Idle;
    }

    /// 按“本地优先于 Remote”推进会话起止；只在按下瞬间检查 `!over_ui` 与 `allowed`，
    /// 且本地按下必须受 `ctx.focused` 门控（未聚焦窗口不得发起本地拖拽）。
    pub(super) fn track(
        &mut self,
        ctx: &FramePointerContext<'_>,
        button: MouseButton,
        allowed: bool,
    ) {
        let remote_jp = ctx.remote.just_pressed(button);
        let remote_jr = ctx.remote.just_released(button);
        let local_jp = ctx.focused && ctx.mouse.just_pressed(button) && !remote_jp;
        let local_jr = ctx.mouse.just_released(button) && !remote_jr;

        // 本地按下具有最高优先级：若窗口聚焦、不在 UI 上且通过归属许可，直接覆盖任何 Remote 会话。
        if local_jp && !ctx.over_ui && allowed {
            self.source = CameraInputSource::Local;
            return;
        }
        if ctx.allow_remote && !self.is_local() && remote_jp && !ctx.over_ui && allowed {
            self.source = CameraInputSource::Remote;
            return;
        }

        match self.source {
            CameraInputSource::Local => {
                if !ctx.focused || local_jr || !ctx.mouse.pressed(button) {
                    self.reset();
                }
            }
            CameraInputSource::Remote => {
                if !ctx.allow_remote || remote_jr || !ctx.remote.pressed(button) {
                    self.reset();
                }
            }
            CameraInputSource::Idle => {}
        }
    }

    /// 若会话活跃且对应源按键仍按住，返回本帧原始物理像素增量。
    pub(super) fn drag_delta(
        &mut self,
        ctx: &FramePointerContext<'_>,
        button: MouseButton,
    ) -> Option<Vec2> {
        match self.source {
            CameraInputSource::Local => {
                if ctx.focused && ctx.mouse.pressed(button) {
                    Some(ctx.local_motion)
                } else {
                    self.reset();
                    None
                }
            }
            CameraInputSource::Remote => {
                if ctx.allow_remote && ctx.remote.pressed(button) {
                    Some(ctx.remote.motion)
                } else {
                    self.reset();
                    None
                }
            }
            CameraInputSource::Idle => None,
        }
    }
}
