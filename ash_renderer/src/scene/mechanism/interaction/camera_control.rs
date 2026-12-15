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

use super::camera_motion::{
    apply_roam_wheel_speed, clamp_dt, effective_move_speed, pan_world_offset, shift_held,
    speed_multiplier, step_smoothed_target, turn_radians, CameraControlMode, CameraDragKind,
    CameraInputArbiter, CameraInputSource, CameraMotionSettings, MiddleButtonOwner,
    RemoteFrameInput, RemoteMouseFeed,
};
use super::pointer_capture::{PointerCapture, PointerCaptureSet};

use ash_macros::system;

/// 环绕距离限制；上限应与场景相机的远平面设置匹配。
const MIN_ORBIT_RADIUS: f32 = 0.5;
const MAX_ORBIT_RADIUS: f32 = 2000.0;

/// 俯仰限位：距极点留 1° 余量，`offset()` 里 `cos(pitch)` 恒非零，
/// look_at 的 up=Y 才不退化。
const PITCH_LIMIT: f32 = 89.0f32.to_radians();

/// 相机缺少透视投影时的默认垂直视场角（45°，与 Bevy 默认一致）。
const FALLBACK_FOV_Y: f32 = std::f32::consts::FRAC_PI_4;

/// 相机控制系统集：日光控制排在其后，保证同一帧共享仲裁结果与中键归属。
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct CameraControlSet;

/// 轨道控制状态；目标点由场景内容在 spawn 时提供。
#[derive(Component, Debug, Clone, Copy)]
pub struct CameraOrbit {
    /// 环绕中心（世界系）。
    pub target: Vec3,
    /// 方位角（rad）：绕 +Y，0 = 相机在 +Z 侧（x = r·sin(yaw)·cos(pitch)）。
    pub yaw: f32,
    /// 仰角（rad）：±PITCH_LIMIT，0 = 相机在水平面上。
    pub pitch: f32,
    /// 到中心距离。
    pub radius: f32,
}

impl CameraOrbit {
    /// 从现有相机位置和注视点反解轨道参数。
    pub fn from_pose(position: Vec3, target: Vec3) -> Self {
        let offset = position - target;
        Self {
            target,
            yaw: ops::atan2(offset.x, offset.z),
            pitch: ops::atan2(offset.y, offset.xz().length()).clamp(-PITCH_LIMIT, PITCH_LIMIT),
            radius: offset.length().max(MIN_ORBIT_RADIUS),
        }
    }

    /// 当前参数下的相机偏移（位置 = target + offset）。
    pub(crate) fn offset(&self) -> Vec3 {
        let (sin_yaw, cos_yaw) = ops::sin_cos(self.yaw);
        let (sin_pitch, cos_pitch) = ops::sin_cos(self.pitch);
        self.radius * Vec3::new(sin_yaw * cos_pitch, sin_pitch, cos_yaw * cos_pitch)
    }

    /// 把轨道参数写回相机 Transform：位置 = target + offset，朝向对准 target。
    pub(crate) fn write_transform(&self, transform: &mut Transform) {
        transform.translation = self.target + self.offset();
        transform.look_at(self.target, Vec3::Y);
    }
}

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
/// 相机与日光控制共用；拖出窗口或滑过 UI 面板时不中断，松键或失焦即归零。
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

/// BRP 相机给值命令：逐项可选（None = 不动该量）。角度用度数（与
/// `TransformEdit` 的欧拉口径一致），zoom 与滚轮的指数缩放同语义（<1 推近、>1 拉远）。
#[derive(Debug, Clone, Copy, Default)]
pub struct CameraOrbitCommand {
    /// 环绕中心（世界系）。
    pub target: Option<Vec3>,
    /// 方位角（度，绝对值覆盖）。
    pub yaw_deg: Option<f32>,
    /// 仰角（度，绝对值覆盖，限位同拖拽）。
    pub pitch_deg: Option<f32>,
    /// 距中心距离（绝对值覆盖，限位同滚轮）。
    pub radius: Option<f32>,
    /// 缩放系数：radius *= zoom 后限位（0.8 = 推近 20%）。
    pub zoom: Option<f32>,
}

/// 相机命令被拒的原因（多相机与无相机分开报，机位目标不明确与无机位可区分）。
#[derive(Debug)]
pub enum CameraCommandError {
    /// World 里没有带 [`CameraOrbit`] 的相机。
    NoCamera,
    /// 带相机实体不止一台（single_mut 拒绝），机位目标不明确。
    AmbiguousCamera,
}

/// 读取当前主相机的轨道参数（只读，供 BRP `camera_get` 与本地优先避让回显共用）。
pub fn read_camera_orbit(world: &mut World) -> Result<CameraOrbit, CameraCommandError> {
    let mut query = world.query_filtered::<&CameraOrbit, With<Camera>>();
    match query.single(world) {
        Ok(orbit) => Ok(*orbit),
        Err(bevy::ecs::query::QuerySingleError::MultipleEntities(_)) => {
            Err(CameraCommandError::AmbiguousCamera)
        }
        Err(_) => Err(CameraCommandError::NoCamera),
    }
}

/// 应用一次 CLI 相机给值：鼠标输入与 BRP 输入汇入同一套球坐标状态——
/// 限位常量、target+offset 加 look_at 的 Transform 写路径全部复用，无两套机位。
pub fn apply_camera_command(
    world: &mut World,
    cmd: CameraOrbitCommand,
) -> Result<CameraOrbit, CameraCommandError> {
    let mut query = world.query::<(&mut Transform, &mut CameraOrbit, &Camera)>();
    match query.single_mut(world) {
        Ok((mut transform, mut orbit, _)) => {
            Ok(apply_orbit_command(&mut transform, &mut orbit, &cmd))
        }
        Err(bevy::ecs::query::QuerySingleError::MultipleEntities(_)) => {
            Err(CameraCommandError::AmbiguousCamera)
        }
        Err(_) => Err(CameraCommandError::NoCamera),
    }
}

/// 应用命令到已选中的相机。
pub(crate) fn apply_orbit_command(
    transform: &mut Transform,
    orbit: &mut CameraOrbit,
    cmd: &CameraOrbitCommand,
) -> CameraOrbit {
    if let Some(target) = cmd.target {
        orbit.target = target;
    }
    if let Some(yaw) = cmd.yaw_deg {
        orbit.yaw = yaw.to_radians();
    }
    if let Some(pitch) = cmd.pitch_deg {
        orbit.pitch = pitch.to_radians().clamp(-PITCH_LIMIT, PITCH_LIMIT);
    }
    if let Some(radius) = cmd.radius {
        orbit.radius = radius.clamp(MIN_ORBIT_RADIUS, MAX_ORBIT_RADIUS);
    }
    if let Some(zoom) = cmd.zoom {
        orbit.radius = (orbit.radius * zoom).clamp(MIN_ORBIT_RADIUS, MAX_ORBIT_RADIUS);
    }
    orbit.write_transform(transform);
    *orbit
}

/// 原地环视的一帧增量：相机位置钉住不动，yaw/pitch 随角位移变化（右拖 = 视线右转、
/// 下拖 = 视线下俯），环绕中心搬到新视线正前方等距处（pivot 跟随，radius 不变）。
fn look_rotate(orbit: &mut CameraOrbit, angle_delta: Vec2) {
    let position = orbit.target + orbit.offset();
    orbit.yaw -= angle_delta.x;
    orbit.pitch = (orbit.pitch + angle_delta.y).clamp(-PITCH_LIMIT, PITCH_LIMIT);
    orbit.target = position - orbit.offset();
}

/// 漫游平移向量（未归一）：WASD 沿视线系（forward = 视线方向），Q/E 世界升降。
/// 俯仰限位保证 forward 不与 Y 平行，right 不退化。
fn fly_vector(forward: Vec3, keys: &ButtonInput<KeyCode>) -> Vec3 {
    let right = forward.cross(Vec3::Y).normalize_or_zero();
    let mut v = Vec3::ZERO;
    if keys.pressed(KeyCode::KeyW) {
        v += forward;
    }
    if keys.pressed(KeyCode::KeyS) {
        v -= forward;
    }
    if keys.pressed(KeyCode::KeyD) {
        v += right;
    }
    if keys.pressed(KeyCode::KeyA) {
        v -= right;
    }
    if keys.pressed(KeyCode::KeyE) {
        v += Vec3::Y;
    }
    if keys.pressed(KeyCode::KeyQ) {
        v -= Vec3::Y;
    }
    v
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
            .add_systems(
                Update,
                camera_control
                    .in_set(CameraControlSet)
                    .after(PointerCaptureSet),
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

    // 主窗口缺席、最小化或刚失焦：清空全部会话、虚拟瞬态与按钮按住态，避免回窗跳变或锁死 Remote。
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

    // 分离本地真实硬件输入与 Remote 虚拟输入。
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

    // 中键按下瞬间锁死归属：Shift+MMB 归相机平移，裸中键留给日光控制。
    let shift = shift_held(&hw.keys);
    let middle_jp_local =
        focused && hw.mouse.just_pressed(MouseButton::Middle) && !remote.just_pressed(MouseButton::Middle);
    let middle_jp_remote = pointer_ctx.allow_remote && remote.just_pressed(MouseButton::Middle);
    if (middle_jp_local || middle_jp_remote) && !ui_wants && shift {
        state.arbiter.middle_owner = Some(MiddleButtonOwner::CameraPan);
    }

    let pan_allowed = state.arbiter.middle_owner == Some(MiddleButtonOwner::CameraPan);
    sessions.left.track(&pointer_ctx, MouseButton::Left, true);
    sessions.right.track(&pointer_ctx, MouseButton::Right, true);
    sessions.pan.track(&pointer_ctx, MouseButton::Middle, pan_allowed);

    if state.arbiter.middle_owner == Some(MiddleButtonOwner::CameraPan) && !sessions.pan.is_active()
    {
        state.arbiter.middle_owner = None;
    }

    // 二次刷新拖拽态（含本帧刚刚开始的本地拖拽），并同步刷新本帧 `pointer_ctx.allow_remote`。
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

    // 滚轮输入：非 UI 悬停时按源仲裁取值。
    // - 查看模式未按右键：指数缩放观察半径 radius。
    // - 漫游模式（或查看模式按住右键环视时）：指数实时微调漫游速度 roam_speed。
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

    // 左键拖拽：查看模式 = 围绕 target 轨道环绕；漫游模式 = 原地转向环视。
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

    // 右键拖拽：双模式下均保持原地环视（相机位置钉住，pivot 跟随）。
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

    // Shift+中键拖拽：1:1 屏幕像素抓取平移（只改 target，yaw/pitch/radius 逐位不变）。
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

    // WASDQE 移动（需窗口聚焦且 UI 未占用键盘）：
    // - 查看模式：速度随观察距离 radius 自适应并限幅；
    // - 漫游模式：恒定基础速度 roam_speed（与 radius 解耦），Shift 加速 / Ctrl 慢速。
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

    // 可选平滑：带死区 snap，收敛后清空 desired 停止每帧写脏 Transform（保护静态收敛）。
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
