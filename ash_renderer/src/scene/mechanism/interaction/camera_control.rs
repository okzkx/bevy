//! 相机输入控制：双输入源仲裁（本地键鼠 > Remote）+ 查看/漫游双模式 + 原始鼠标增量。
//! Update 写 Transform，传播后由 Last 的帧循环读取；系统排在 PointerCaptureSet 之后。
//! 不抓取指针；拖拽会话只在按下起点检查 UI 悬停，接管后滑过面板或离窗均不断流。

use bevy::{
    camera::{Camera, Projection},
    ecs::system::SystemParam,
    input::{
        keyboard::KeyCode,
        mouse::{
            AccumulatedMouseMotion, AccumulatedMouseScroll, MouseButton, MouseScrollPixelsPerLine,
        },
        ButtonInput,
    },
    math::ops,
    prelude::*,
    window::{PrimaryWindow, Window, WindowFocused},
};

use crate::common::error_syntax::OnceLog;

use super::camera_input_arbiter::CameraInputArbiter;
use super::camera_motion_settings::{
    apply_roam_wheel_speed, clamp_dt, effective_move_speed, pan_world_offset, shift_held,
    speed_multiplier, step_smoothed_target, turn_radians, CameraControlMode, CameraDragKind,
    CameraInputSource, CameraMotionSettings, MiddleButtonOwner,
};
use super::camera_orbit::{
    fly_vector, look_rotate, CameraOrbit, MAX_ORBIT_RADIUS, MIN_ORBIT_RADIUS, PITCH_LIMIT,
};
use super::drag_session::{DragSession, FramePointerContext};
use super::pointer_capture::{PointerCapture, PointerCaptureSet};
use super::remote_mouse_feed::{RemoteFrameInput, RemoteMouseFeed};
use super::virtual_cursor_settings::VirtualCursorSettings;
use super::virtual_cursor_state::{update_virtual_cursor, VirtualCursorSet, VirtualCursorState};

use ash_macros::system;

/// 相机缺少透视投影时的默认垂直视场角（45°，与 Bevy 默认一致）。
const FALLBACK_FOV_Y: f32 = std::f32::consts::FRAC_PI_4;

/// 相机控制系统集：日光控制排在其后，保证同一帧共享仲裁结果与中键归属。
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct CameraControlSet;

/// 可交互的主窗口：缺席或最小化（宽/高 ≤ 0）时为 None。
pub(super) fn active_window<'w>(
    windows: &'w Query<&Window, With<PrimaryWindow>>,
) -> Option<&'w Window> {
    let window = windows.single().ok()?;
    if window.width() <= 0.0 || window.height() <= 0.0 {
        return None;
    }
    Some(window)
}

/// 相机控制跨帧局部会话束（左键、右键、Shift+中键平移与可选平滑目标点）。
#[derive(Default)]
struct CameraSessions {
    left: DragSession,
    right: DragSession,
    pan: DragSession,
    /// 可选平滑模式下的期望目标点（`None` = 无待收敛位移）。
    smooth_desired_target: Option<Vec3>,
}

impl CameraSessions {
    fn reset_all(&mut self) {
        self.left.reset();
        self.right.reset();
        self.pan.reset();
        self.smooth_desired_target = None;
    }

    fn any_local_active(&self) -> bool {
        self.left.is_local() || self.right.is_local() || self.pan.is_local()
    }

    fn dragging_kind(&self, mode: CameraControlMode) -> Option<CameraDragKind> {
        if self.pan.is_active() {
            Some(CameraDragKind::Pan)
        } else if self.right.is_active() {
            Some(CameraDragKind::Look)
        } else if self.left.is_active() {
            Some(match mode {
                CameraControlMode::Inspect => CameraDragKind::Orbit,
                CameraControlMode::Roam => CameraDragKind::Look,
            })
        } else {
            None
        }
    }
}

/// 注册相机控制系统、运动设置、输入源仲裁器与虚拟鼠标增量通道。
pub struct AshCameraControlPlugin;

impl Plugin for AshCameraControlPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PointerCapture>()
            .init_resource::<CameraMotionSettings>()
            .init_resource::<CameraInputArbiter>()
            .init_resource::<RemoteMouseFeed>()
            .init_resource::<VirtualCursorSettings>()
            .init_resource::<VirtualCursorState>()
            .add_systems(
                Update,
                (
                    update_virtual_cursor
                        .in_set(VirtualCursorSet)
                        .before(CameraControlSet),
                    camera_control
                        .in_set(CameraControlSet)
                        .after(PointerCaptureSet),
                ),
            );
    }
}

/// 检查是否存在本地键盘漫游按键（WASDQE）按下。
fn any_fly_key_pressed(keys: &ButtonInput<KeyCode>) -> bool {
    [
        KeyCode::KeyW,
        KeyCode::KeyS,
        KeyCode::KeyA,
        KeyCode::KeyD,
        KeyCode::KeyQ,
        KeyCode::KeyE,
    ]
    .into_iter()
    .any(|k| keys.pressed(k))
}

/// 检查鼠标左/右/中键是否存在非 Remote 源触发的本地按下或按住。
fn has_local_mouse_button_activity(
    mouse: &ButtonInput<MouseButton>,
    remote: &RemoteFrameInput,
) -> bool {
    [MouseButton::Left, MouseButton::Right, MouseButton::Middle]
        .into_iter()
        .any(|btn| {
            (mouse.just_pressed(btn) && !remote.just_pressed(btn))
                || (mouse.pressed(btn) && !remote.pressed(btn))
        })
}

/// 从相机投影组件读取垂直 FOV（非透视投影回落 45°）。
fn vertical_fov(projection: &Projection) -> f32 {
    match projection {
        Projection::Perspective(p) => p.fov,
        _ => FALLBACK_FOV_Y,
    }
}

/// 相机控制消费的窗口与硬件输入参数束。
#[derive(SystemParam)]
struct CameraHardwareInput<'w, 's> {
    windows: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
    focus_events: MessageReader<'w, 's, WindowFocused>,
    mouse: ResMut<'w, ButtonInput<MouseButton>>,
    raw_motion: Res<'w, AccumulatedMouseMotion>,
    keys: Res<'w, ButtonInput<KeyCode>>,
    scroll: Res<'w, AccumulatedMouseScroll>,
    pixels_per_line: Res<'w, MouseScrollPixelsPerLine>,
    time: Res<'w, Time>,
}

/// 相机控制消费的仲裁与设置状态参数束。
#[derive(SystemParam)]
struct CameraControlState<'w> {
    capture: Res<'w, PointerCapture>,
    settings: ResMut<'w, CameraMotionSettings>,
    remote_feed: ResMut<'w, RemoteMouseFeed>,
    arbiter: ResMut<'w, CameraInputArbiter>,
}

/// 失焦或窗口不可交互时同步复位鼠标主三键的 `ButtonInput` 态与虚拟通道，
/// 防止 `RemoteMouseFeed::held` 清空后残留的 `ButtonInput::pressed` 被误判为持续本地按住而永久锁死 Remote。
fn clear_focus_lost_state(
    mouse: &mut ButtonInput<MouseButton>,
    sessions: &mut CameraSessions,
    remote_feed: &mut RemoteMouseFeed,
    arbiter: &mut CameraInputArbiter,
) {
    for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
        mouse.reset(button);
    }
    sessions.reset_all();
    remote_feed.clear_transient();
    arbiter.reset_sessions();
}

/// Update 中执行双源仲裁（键鼠 > Remote）与查看/漫游双模式相机控制。
#[system]
fn camera_control(
    mut hw: CameraHardwareInput,
    mut state: CameraControlState,
    mut cameras: Query<(&mut Transform, &mut CameraOrbit, &Projection), With<Camera>>,
    mut sessions: Local<CameraSessions>,
    mut engaged: Local<OnceLog>,
) {
    let mut focus_lost = false;
    for ev in hw.focus_events.read() {
        if !ev.focused {
            focus_lost = true;
        }
    }

    let Some(window) = active_window(&hw.windows) else {
        clear_focus_lost_state(
            &mut hw.mouse,
            &mut sessions,
            &mut state.remote_feed,
            &mut state.arbiter,
        );
        return;
    };
    if focus_lost {
        clear_focus_lost_state(
            &mut hw.mouse,
            &mut sessions,
            &mut state.remote_feed,
            &mut state.arbiter,
        );
        return;
    }

    let focused = window.focused;
    let raw_dt = hw.time.delta_secs();
    let dt = clamp_dt(raw_dt, state.settings.max_dt);
    let remote = state.remote_feed.take_frame();
    let ui_wants = state.capture.over_ui;

    let total_scroll_lines = hw.scroll.to_lines(&hw.pixels_per_line).delta.y;
    let local_scroll_lines = total_scroll_lines - remote.scroll_lines;
    let local_motion = if focused {
        hw.raw_motion.delta
    } else {
        Vec2::ZERO
    };
    let local_fly_pressed =
        focused && !state.capture.wants_keyboard && any_fly_key_pressed(&hw.keys);
    let local_button_activity = focused && has_local_mouse_button_activity(&hw.mouse, &remote);
    let local_scroll_activity = focused && local_scroll_lines.abs() > 1e-4;
    let local_activity = local_fly_pressed
        || local_button_activity
        || local_scroll_activity
        || local_motion != Vec2::ZERO;

    state.arbiter.advance(
        raw_dt,
        local_activity,
        sessions.any_local_active(),
        remote.has_activity(),
        state.settings.local_hold_secs,
    );
    state.arbiter.frame_remote = remote;

    let mut pointer_ctx = FramePointerContext {
        mouse: &hw.mouse,
        remote: &remote,
        focused,
        over_ui: ui_wants,
        allow_remote: state.arbiter.allow_remote_this_frame,
        local_motion,
    };

    let shift = shift_held(&hw.keys);
    let middle_jp_local = focused
        && hw.mouse.just_pressed(MouseButton::Middle)
        && !remote.just_pressed(MouseButton::Middle);
    let middle_jp_remote = pointer_ctx.allow_remote && remote.just_pressed(MouseButton::Middle);
    if (middle_jp_local || middle_jp_remote) && !ui_wants && shift {
        state.arbiter.middle_owner = Some(MiddleButtonOwner::CameraPan);
    }

    let pan_allowed = state.arbiter.middle_owner == Some(MiddleButtonOwner::CameraPan);
    sessions.left.track(&pointer_ctx, MouseButton::Left, true);
    sessions.right.track(&pointer_ctx, MouseButton::Right, true);
    sessions
        .pan
        .track(&pointer_ctx, MouseButton::Middle, pan_allowed);

    if state.arbiter.middle_owner == Some(MiddleButtonOwner::CameraPan) && !sessions.pan.is_active()
    {
        state.arbiter.middle_owner = None;
    }

    if sessions.any_local_active() {
        state.arbiter.local_dragging = true;
        state.arbiter.local_hold_remaining = state.settings.local_hold_secs;
        state.arbiter.active_source = CameraInputSource::Local;
        state.arbiter.allow_remote_this_frame = false;
    } else {
        state.arbiter.local_dragging = false;
    }
    pointer_ctx.allow_remote = state.arbiter.allow_remote_this_frame;
    state.arbiter.dragging_kind = sessions.dragging_kind(state.settings.mode);

    let mode = state.settings.mode;
    let mut dirty = false;

    let scroll_lines = if local_scroll_activity {
        local_scroll_lines
    } else if pointer_ctx.allow_remote {
        remote.scroll_lines
    } else {
        0.0
    };
    if scroll_lines.abs() > 1e-4 && !ui_wants {
        let adjust_speed = mode == CameraControlMode::Roam || sessions.right.is_active();
        if adjust_speed {
            let next_speed =
                apply_roam_wheel_speed(state.settings.roam_speed, scroll_lines, &state.settings);
            if (next_speed - state.settings.roam_speed).abs() > 1e-5 {
                state.settings.roam_speed = next_speed;
            }
        } else {
            for (_, mut orbit, _) in &mut cameras {
                orbit.radius = (orbit.radius * ops::powf(state.settings.zoom_step, scroll_lines))
                    .clamp(MIN_ORBIT_RADIUS, MAX_ORBIT_RADIUS);
                dirty = true;
            }
        }
    }

    if let Some(delta) = sessions.left.drag_delta(&pointer_ctx, MouseButton::Left)
        && delta != Vec2::ZERO
    {
        let angle = turn_radians(delta, state.settings.look_sensitivity);
        for (_, mut orbit, _) in &mut cameras {
            match mode {
                CameraControlMode::Inspect => {
                    orbit.yaw -= angle.x;
                    orbit.pitch = (orbit.pitch + angle.y).clamp(-PITCH_LIMIT, PITCH_LIMIT);
                }
                CameraControlMode::Roam => look_rotate(&mut orbit, angle),
            }
        }
        sessions.smooth_desired_target = None;
        dirty = true;
    }

    if let Some(delta) = sessions.right.drag_delta(&pointer_ctx, MouseButton::Right)
        && delta != Vec2::ZERO
    {
        let angle = turn_radians(delta, state.settings.look_sensitivity);
        for (_, mut orbit, _) in &mut cameras {
            look_rotate(&mut orbit, angle);
        }
        sessions.smooth_desired_target = None;
        dirty = true;
    }

    if let Some(delta) = sessions.pan.drag_delta(&pointer_ctx, MouseButton::Middle)
        && delta != Vec2::ZERO
    {
        let viewport_h_px = window.physical_height().max(1) as f32;
        for (transform, mut orbit, projection) in &mut cameras {
            let fov_y = vertical_fov(projection);
            let offset = pan_world_offset(
                delta,
                orbit.radius,
                fov_y,
                viewport_h_px,
                *transform.right(),
                *transform.up(),
            );
            orbit.target += offset;
        }
        sessions.smooth_desired_target = None;
        dirty = true;
    }

    let mut step_delta = Vec3::ZERO;
    if local_fly_pressed {
        let mult = speed_multiplier(&hw.keys, &state.settings);
        for (_, orbit, _) in &cameras {
            let v = fly_vector(-orbit.offset().normalize_or_zero(), &hw.keys);
            if v != Vec3::ZERO {
                let speed = effective_move_speed(mode, orbit.radius, &state.settings, mult);
                step_delta = v.normalize_or_zero() * (speed * dt);
                break;
            }
        }
    }

    if step_delta != Vec3::ZERO {
        if state.settings.smoothing > 0.0 {
            if let Ok((_, orbit, _)) = cameras.single() {
                let base = sessions.smooth_desired_target.unwrap_or(orbit.target);
                sessions.smooth_desired_target = Some(base + step_delta);
            }
        } else {
            for (_, mut orbit, _) in &mut cameras {
                orbit.target += step_delta;
            }
            sessions.smooth_desired_target = None;
            dirty = true;
        }
    }

    if let Some(desired) = sessions.smooth_desired_target {
        if state.settings.smoothing <= 0.0 {
            for (_, mut orbit, _) in &mut cameras {
                orbit.target = desired;
            }
            sessions.smooth_desired_target = None;
            dirty = true;
        } else if let Ok((_, mut orbit, _)) = cameras.single_mut() {
            let next = step_smoothed_target(orbit.target, desired, state.settings.smoothing, dt);
            if next != orbit.target {
                orbit.target = next;
                dirty = true;
            }
            if next == desired {
                sessions.smooth_desired_target = None;
            }
        }
    }

    if !dirty {
        return;
    }
    for (mut transform, orbit, _) in &mut cameras {
        orbit.write_transform(&mut transform);
    }
    if let Ok((_, orbit, _)) = cameras.single() {
        engaged.log(|| {
            info!(
                "相机控制首次接管：mode={} yaw {:.3} rad / pitch {:.3} rad / radius {:.3}（键鼠优先 + 双模式已生效）",
                state.settings.mode.as_str(),
                orbit.yaw,
                orbit.pitch,
                orbit.radius,
            );
        });
    }
}

#[cfg(test)]
#[path = "camera_control_tests.rs"]
mod tests;
