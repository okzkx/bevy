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

use ash_common::error_syntax::OnceLog;

use super::camera_focus::{focus_camera_on_selection, CameraFocusRequest};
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
use super::selection::{
    LastScenePick, PendingScenePick, PickClickSettings, ScenePickRequest, SelectedEntity,
    SelectionSource,
};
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

/// 左键短按点选追踪器（区分「点击拾取」与「左键相机拖拽」）。
#[derive(Clone, Copy, Debug)]
struct LeftClickTracker {
    source: CameraInputSource,
    press_pos_logical: Vec2,
    travel_logical: f32,
    exceeded: bool,
}

/// 相机控制跨帧局部会话束（左键、右键、Shift+中键平移、左键点选追踪与可选平滑目标点）。
#[derive(Default)]
struct CameraSessions {
    left: DragSession,
    right: DragSession,
    pan: DragSession,
    left_click: Option<LeftClickTracker>,
    /// 可选平滑模式下的期望目标点（`None` = 无待收敛位移）。
    smooth_desired_target: Option<Vec3>,
    /// 上次平滑步进写回的 `orbit.target`，用于检测外部聚焦或 `set_camera` 改写并取消残留平滑。
    last_smooth_target: Option<Vec3>,
}

impl CameraSessions {
    fn reset_all(&mut self) {
        self.left.reset();
        self.right.reset();
        self.pan.reset();
        self.left_click = None;
        self.smooth_desired_target = None;
        self.last_smooth_target = None;
    }

    fn cancel_smoothing(&mut self) {
        self.smooth_desired_target = None;
        self.last_smooth_target = None;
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
            .init_resource::<SelectedEntity>()
            .init_resource::<PickClickSettings>()
            .init_resource::<PendingScenePick>()
            .init_resource::<LastScenePick>()
            .init_resource::<CameraFocusRequest>()
            .add_systems(
                Update,
                (
                    update_virtual_cursor
                        .in_set(VirtualCursorSet)
                        .before(CameraControlSet),
                    camera_control
                        .in_set(CameraControlSet)
                        .after(PointerCaptureSet),
                    apply_camera_focus.after(CameraControlSet),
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
    pick_settings: Res<'w, PickClickSettings>,
    pending_pick: ResMut<'w, PendingScenePick>,
    selected: ResMut<'w, SelectedEntity>,
    focus_request: ResMut<'w, CameraFocusRequest>,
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
    let remote_last_physical = state.remote_feed.last_physical_pos();
    let remote = state.remote_feed.take_frame();
    let ui_wants = state.capture.over_ui;

    // Esc 清空当前选中；F 聚焦相机到当前选中目标（均仅在窗口聚焦且界面未占用键盘输入时生效）。
    if focused && !state.capture.wants_keyboard {
        if hw.keys.just_pressed(KeyCode::Escape) {
            state.selected.clear(SelectionSource::ViewportPick);
        }
        if hw.keys.just_pressed(KeyCode::KeyF) && !state.selected.is_empty() {
            sessions.cancel_smoothing();
            state.focus_request.request();
        }
    }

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

    // —— 左键点击 / 拖拽分离：记录非 UI 按下起点，抬起时累计位移 ≤ 阈值触发一次场景拾取 ——
    let scale_factor = window.scale_factor().max(0.01);
    let viewport_logical = Vec2::new(window.width(), window.height());
    let local_cursor_logical = window.cursor_position();
    let remote_cursor_logical = local_cursor_logical.or_else(|| {
        remote_last_physical.map(|p| Vec2::new(p.x as f32, p.y as f32) / scale_factor)
    });
    let local_lmb_jp = focused
        && hw.mouse.just_pressed(MouseButton::Left)
        && !remote.just_pressed(MouseButton::Left);
    let remote_lmb_jp = pointer_ctx.allow_remote && remote.just_pressed(MouseButton::Left);
    if local_lmb_jp {
        sessions.left_click = (!ui_wants)
            .then_some(local_cursor_logical)
            .flatten()
            .filter(|pos| {
                pos.x >= 0.0
                    && pos.y >= 0.0
                    && pos.x <= viewport_logical.x
                    && pos.y <= viewport_logical.y
            })
            .map(|press_pos_logical| LeftClickTracker {
                source: CameraInputSource::Local,
                press_pos_logical,
                travel_logical: 0.0,
                exceeded: false,
            });
    } else if remote_lmb_jp && sessions.left_click.is_none_or(|t| t.source != CameraInputSource::Local)
    {
        sessions.left_click = (!ui_wants)
            .then_some(remote_cursor_logical)
            .flatten()
            .filter(|pos| {
                pos.x >= 0.0
                    && pos.y >= 0.0
                    && pos.x <= viewport_logical.x
                    && pos.y <= viewport_logical.y
            })
            .map(|press_pos_logical| LeftClickTracker {
                source: CameraInputSource::Remote,
                press_pos_logical,
                travel_logical: 0.0,
                exceeded: false,
            });
    }

    let threshold_px = state.pick_settings.max_click_drag_px.max(0.5);
    if let Some(mut tracker) = sessions.left_click {
        let mut drop_tracker = false;
        let mut emit_pick_pos: Option<Vec2> = None;
        match tracker.source {
            CameraInputSource::Local => {
                let motion_logical = local_motion / scale_factor;
                tracker.travel_logical += motion_logical.length();
                if let Some(cur) = local_cursor_logical
                    && (cur - tracker.press_pos_logical).length() > threshold_px
                {
                    tracker.exceeded = true;
                }
                if tracker.travel_logical > threshold_px {
                    tracker.exceeded = true;
                }
                let local_jr =
                    hw.mouse.just_released(MouseButton::Left) && !remote.just_released(MouseButton::Left);
                if !focused {
                    drop_tracker = true;
                } else if local_jr || !hw.mouse.pressed(MouseButton::Left) {
                    drop_tracker = true;
                    if !tracker.exceeded && !ui_wants {
                        emit_pick_pos = Some(local_cursor_logical.unwrap_or(tracker.press_pos_logical));
                    }
                }
            }
            CameraInputSource::Remote => {
                if !pointer_ctx.allow_remote {
                    drop_tracker = true;
                } else {
                    let motion_logical = remote.motion / scale_factor;
                    tracker.travel_logical += motion_logical.length();
                    if let Some(cur) = remote_cursor_logical
                        && (cur - tracker.press_pos_logical).length() > threshold_px
                    {
                        tracker.exceeded = true;
                    }
                    if tracker.travel_logical > threshold_px {
                        tracker.exceeded = true;
                    }
                    if remote.just_released(MouseButton::Left) || !remote.pressed(MouseButton::Left)
                    {
                        drop_tracker = true;
                        if !tracker.exceeded && !ui_wants {
                            emit_pick_pos =
                                Some(remote_cursor_logical.unwrap_or(tracker.press_pos_logical));
                        }
                    }
                }
            }
            CameraInputSource::Idle => {
                drop_tracker = true;
            }
        }
        if let Some(pos) = emit_pick_pos {
            let clamped = Vec2::new(
                pos.x.clamp(0.0, viewport_logical.x),
                pos.y.clamp(0.0, viewport_logical.y),
            );
            state.pending_pick.set(ScenePickRequest {
                screen_pos_logical: clamped,
                viewport_logical,
                source: SelectionSource::ViewportPick,
                force_cpu: false,
            });
        }
        sessions.left_click = (!drop_tracker).then_some(tracker);
    }

    let suppress_left_orbit = sessions.left_click.is_some_and(|t| !t.exceeded);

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

    if !suppress_left_orbit
        && let Some(delta) = sessions.left.drag_delta(&pointer_ctx, MouseButton::Left)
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
        sessions.cancel_smoothing();
        dirty = true;
    }

    // 若外部聚焦（KeyF）或 BRP `set_camera` 改写了 `orbit.target`，立刻取消残留平滑目标防镜头回弹。
    if let (Some(prev), Ok((_, orbit, _))) = (sessions.last_smooth_target, cameras.single())
        && (orbit.target - prev).length_squared() > 1e-8
    {
        sessions.cancel_smoothing();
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
                sessions.last_smooth_target = Some(orbit.target);
            }
        } else {
            for (_, mut orbit, _) in &mut cameras {
                orbit.target += step_delta;
            }
            sessions.cancel_smoothing();
            dirty = true;
        }
    }

    if let Some(desired) = sessions.smooth_desired_target {
        if state.settings.smoothing <= 0.0 {
            for (_, mut orbit, _) in &mut cameras {
                orbit.target = desired;
            }
            sessions.cancel_smoothing();
            dirty = true;
        } else if let Ok((_, mut orbit, _)) = cameras.single_mut() {
            let next = step_smoothed_target(orbit.target, desired, state.settings.smoothing, dt);
            if next != orbit.target {
                orbit.target = next;
                dirty = true;
            }
            if next == desired {
                sessions.cancel_smoothing();
            } else {
                sessions.last_smooth_target = Some(next);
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

/// 消费一次跨帧相机聚焦请求（由快捷键 `F` 或实体树按钮发起），将主相机对准当前选中目标。
#[system]
fn apply_camera_focus(world: &mut World) {
    let should_focus = world
        .get_resource_mut::<CameraFocusRequest>()
        .is_some_and(|mut req| req.take());
    if should_focus {
        focus_camera_on_selection(world);
    }
}
