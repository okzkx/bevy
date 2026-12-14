//! 自由观察相机运动参数、双模式纯算法与双源输入仲裁（本地键鼠优先于 Remote）。
//!
//! 本模块收拢相机交互的参数真源（`overlay` 设置页与 `remote` 校验共用同一范围常量）、
//! 查看/漫游双模式的速度与平移换算，以及本地键鼠与 BRP 虚拟鼠标之间的优先级仲裁，
//! 避免控制逻辑与参数校验分散在协议层与界面层。

use std::ops::RangeInclusive;

use bevy::{
    input::{keyboard::KeyCode, mouse::MouseButton, ButtonInput},
    math::{ops, DVec2},
    prelude::*,
};

/// 基准角灵敏度：1080 物理像素对应旋转一周（与窗口尺寸与 DPI 解耦）。
pub const BASE_RAD_PER_PHYSICAL_PX: f32 = std::f32::consts::TAU / 1080.0;

/// 漫游恒定基础速度范围（m/s）。
pub const ROAM_SPEED_RANGE: RangeInclusive<f32> = 0.25..=200.0;
/// 查看模式按观察距离缩放的速度系数范围（1/s）。
pub const INSPECT_SPEED_FACTOR_RANGE: RangeInclusive<f32> = 0.05..=5.0;
/// Shift 加速乘子范围。
pub const BOOST_MULTIPLIER_RANGE: RangeInclusive<f32> = 1.0..=16.0;
/// Ctrl 慢速乘子范围。
pub const SLOW_MULTIPLIER_RANGE: RangeInclusive<f32> = 0.05..=1.0;
/// 旋转灵敏度倍率范围（乘以 [`BASE_RAD_PER_PHYSICAL_PX`]）。
pub const LOOK_SENSITIVITY_RANGE: RangeInclusive<f32> = 0.1..=5.0;
/// 滚轮每格缩放因子范围（< 1 表示推近）。
pub const ZOOM_STEP_RANGE: RangeInclusive<f32> = 0.75..=0.99;
/// 漫游态滚轮每格调速倍率范围。
pub const ROAM_WHEEL_STEP_RANGE: RangeInclusive<f32> = 1.02..=1.5;
/// 单帧最大步长上限范围（s）。
pub const MAX_DT_RANGE: RangeInclusive<f32> = 0.01..=0.25;
/// 可选指数平滑强度范围（0 = 关闭；越大越柔缓）。
pub const SMOOTHING_RANGE: RangeInclusive<f32> = 0.0..=0.95;
/// 本地键鼠活跃后对 Remote 保持优先权的冷却时长范围（s）。
pub const LOCAL_HOLD_SECS_RANGE: RangeInclusive<f32> = 0.0..=5.0;

/// 查看模式下距离自适应速度的默认下限与上限（m/s）。
pub const DEFAULT_INSPECT_MIN_SPEED: f32 = 0.5;
pub const DEFAULT_INSPECT_MAX_SPEED: f32 = 150.0;
/// 平滑插值停稳死区：残余距离小于该阈值时直接贴合目标，停止写脏 Transform。
pub const SMOOTH_SNAP_EPSILON: f32 = 1e-4;
/// 平滑衰减基准速率系数（按帧率无关的 `1 - exp(-rate * dt)` 推进）。
const SMOOTH_DECAY_RATE: f32 = 18.0;

/// 自由观察相机消费端工作模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CameraControlMode {
    /// 场景查看模式（参考 Unity Scene View）：左键环绕、右键原地环视、
    /// Shift+中键 1:1 屏幕抓取平移、滚轮缩放半径，位移速度随观察距离自适应并限幅。
    #[default]
    Inspect,
    /// 场景漫游模式：WASDQE 以恒定速度移动（与缩放半径解耦）、鼠标转向环视、
    /// Shift/Ctrl 变速、滚轮实时调整漫游速度。
    Roam,
}

impl CameraControlMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inspect => "inspect",
            Self::Roam => "roam",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Inspect => "场景查看（距离自适应）",
            Self::Roam => "场景漫游（恒定速度）",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "inspect" | "scene" | "view" => Some(Self::Inspect),
            "roam" | "fly" => Some(Self::Roam),
            _ => None,
        }
    }
}

/// 本帧或当前持有相机控制权的输入来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CameraInputSource {
    /// 当前无活跃输入源。
    #[default]
    Idle,
    /// 本地物理键鼠（优先级最高）。
    Local,
    /// BRP 远程输入（虚拟鼠标或 `set_camera`；仅本地空闲且过冷却后生效）。
    Remote,
}

impl CameraInputSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Local => "local",
            Self::Remote => "remote",
        }
    }
}

/// 当前正在进行的相机拖拽语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraDragKind {
    Orbit,
    Look,
    Pan,
}

impl CameraDragKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Orbit => "orbit",
            Self::Look => "look",
            Self::Pan => "pan",
        }
    }
}

/// 中键按下瞬间锁定的归属方，避免拖拽中途按/松 Shift 导致平移与太阳旋转互抢。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MiddleButtonOwner {
    CameraPan,
    LightOrbit,
}

/// 自由观察相机运动与交互设置（内存态，不落盘）。
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct CameraMotionSettings {
    /// 消费端模式：场景查看或场景漫游。
    pub mode: CameraControlMode,
    /// 漫游模式基础速度（m/s，与 `radius` 解耦）。
    pub roam_speed: f32,
    /// 查看模式速度距离系数（m/s 每米半径，受上下限夹紧）。
    pub inspect_speed_factor: f32,
    /// 查看模式最小移动速度（m/s）。
    pub inspect_min_speed: f32,
    /// 查看模式最大移动速度（m/s）。
    pub inspect_max_speed: f32,
    /// Shift 加速乘子。
    pub boost_multiplier: f32,
    /// Ctrl 慢速乘子。
    pub slow_multiplier: f32,
    /// 鼠标旋转灵敏度倍率（1.0 = [`BASE_RAD_PER_PHYSICAL_PX`]）。
    pub look_sensitivity: f32,
    /// 滚轮缩放因子（滚近 `×zoom_step`，滚远 `÷zoom_step`）。
    pub zoom_step: f32,
    /// 漫游态滚轮每格调速倍率。
    pub roam_wheel_step: f32,
    /// 单帧最大时间步长夹紧值（s），防卡顿瞬移。
    pub max_dt: f32,
    /// 可选目标点平滑强度（0 = 关，> 0 带死区截断）。
    pub smoothing: f32,
    /// 本地键鼠活跃后对 Remote 维持优先权的冷却秒数。
    pub local_hold_secs: f32,
}

impl Default for CameraMotionSettings {
    fn default() -> Self {
        Self {
            mode: CameraControlMode::Inspect,
            roam_speed: 5.0,
            inspect_speed_factor: 0.5,
            inspect_min_speed: DEFAULT_INSPECT_MIN_SPEED,
            inspect_max_speed: DEFAULT_INSPECT_MAX_SPEED,
            boost_multiplier: 4.0,
            slow_multiplier: 0.25,
            look_sensitivity: 1.0,
            zoom_step: 0.95,
            roam_wheel_step: 1.15,
            max_dt: 0.1,
            smoothing: 0.0,
            local_hold_secs: 0.5,
        }
    }
}

impl CameraMotionSettings {
    /// 把全部数值参数夹紧到合法范围，保证外部写回与滑杆同源有效。
    pub fn clamp_all(&mut self) {
        self.roam_speed = self
            .roam_speed
            .clamp(*ROAM_SPEED_RANGE.start(), *ROAM_SPEED_RANGE.end());
        self.inspect_speed_factor = self.inspect_speed_factor.clamp(
            *INSPECT_SPEED_FACTOR_RANGE.start(),
            *INSPECT_SPEED_FACTOR_RANGE.end(),
        );
        self.inspect_min_speed = self
            .inspect_min_speed
            .clamp(*ROAM_SPEED_RANGE.start(), *ROAM_SPEED_RANGE.end());
        self.inspect_max_speed = self
            .inspect_max_speed
            .clamp(self.inspect_min_speed, *ROAM_SPEED_RANGE.end());
        self.boost_multiplier = self
            .boost_multiplier
            .clamp(*BOOST_MULTIPLIER_RANGE.start(), *BOOST_MULTIPLIER_RANGE.end());
        self.slow_multiplier = self
            .slow_multiplier
            .clamp(*SLOW_MULTIPLIER_RANGE.start(), *SLOW_MULTIPLIER_RANGE.end());
        self.look_sensitivity = self
            .look_sensitivity
            .clamp(*LOOK_SENSITIVITY_RANGE.start(), *LOOK_SENSITIVITY_RANGE.end());
        self.zoom_step = self
            .zoom_step
            .clamp(*ZOOM_STEP_RANGE.start(), *ZOOM_STEP_RANGE.end());
        self.roam_wheel_step = self
            .roam_wheel_step
            .clamp(*ROAM_WHEEL_STEP_RANGE.start(), *ROAM_WHEEL_STEP_RANGE.end());
        self.max_dt = self
            .max_dt
            .clamp(*MAX_DT_RANGE.start(), *MAX_DT_RANGE.end());
        self.smoothing = self
            .smoothing
            .clamp(*SMOOTHING_RANGE.start(), *SMOOTHING_RANGE.end());
        self.local_hold_secs = self
            .local_hold_secs
            .clamp(*LOCAL_HOLD_SECS_RANGE.start(), *LOCAL_HOLD_SECS_RANGE.end());
    }
}

/// BRP 虚拟鼠标向交互层提交的独立输入通道。
///
/// `remote/edit/mouse.rs` 在向 `Messages<WindowEvent>` 注入的同时同步写入本资源：
/// 一方面为原始增量拖拽补齐物理像素差值，另一方面让仲裁器无需猜测即可把虚拟鼠标
/// 与本地物理键鼠精确分开。
#[derive(Resource, Default, Debug, Clone)]
pub struct RemoteMouseFeed {
    /// 上一次虚拟 `mouse_move` 对应的物理像素坐标；首次移动不产生跳变增量。
    last_physical_pos: Option<DVec2>,
    /// 本帧累积的虚拟物理像素增量（在 `Update` 消费后清零）。
    pending_motion: Vec2,
    /// 本帧累积的虚拟滚轮行数（在 `Update` 消费后清零）。
    pending_scroll_lines: f32,
    /// 虚拟按键当前按住状态（左/右/中）。
    held: [bool; 3],
    /// 本帧虚拟按下边沿（左/右/中）。
    just_pressed: [bool; 3],
    /// 本帧虚拟抬起边沿（左/右/中）。
    just_released: [bool; 3],
}

impl RemoteMouseFeed {
    fn button_slot(button: MouseButton) -> Option<usize> {
        match button {
            MouseButton::Left => Some(0),
            MouseButton::Right => Some(1),
            MouseButton::Middle => Some(2),
            _ => None,
        }
    }

    /// 记录一次虚拟光标移动（物理像素坐标），已有前值时累积差值增量。
    pub fn record_move(&mut self, physical_pos: DVec2) {
        if let Some(prev) = self.last_physical_pos {
            let d = physical_pos - prev;
            self.pending_motion += Vec2::new(d.x as f32, d.y as f32);
        }
        self.last_physical_pos = Some(physical_pos);
    }

    /// 记录一次虚拟按键按下或抬起。
    pub fn record_button(&mut self, button: MouseButton, pressed: bool) {
        let Some(slot) = Self::button_slot(button) else {
            return;
        };
        if pressed {
            if !self.held[slot] {
                self.just_pressed[slot] = true;
            }
            self.held[slot] = true;
        } else {
            if self.held[slot] {
                self.just_released[slot] = true;
            }
            self.held[slot] = false;
        }
    }

    /// 释放全部虚拟按住键（对应 `mouse_button(all=true)` 或失焦保险）。
    pub fn release_all(&mut self) {
        for slot in 0..3 {
            if self.held[slot] {
                self.just_released[slot] = true;
                self.held[slot] = false;
            }
        }
    }

    /// 记录一次虚拟滚轮（已换算为行数）。
    pub fn record_scroll_lines(&mut self, lines: f32) {
        self.pending_scroll_lines += lines;
    }

    /// 取出本帧单帧快照并排空边沿与脉冲计数（保持 `held` 与 `last_physical_pos`）。
    pub(super) fn take_frame(&mut self) -> RemoteFrameInput {
        RemoteFrameInput {
            motion: std::mem::take(&mut self.pending_motion),
            scroll_lines: std::mem::take(&mut self.pending_scroll_lines),
            held: self.held,
            just_pressed: std::mem::take(&mut self.just_pressed),
            just_released: std::mem::take(&mut self.just_released),
        }
    }

    /// 失焦/最小化时清理按住与瞬态脉冲，保留位置基准免于回窗误判。
    pub(super) fn clear_transient(&mut self) {
        self.pending_motion = Vec2::ZERO;
        self.pending_scroll_lines = 0.0;
        self.held = [false; 3];
        self.just_pressed = [false; 3];
        self.just_released = [false; 3];
    }
}

/// 单个 `Update` 帧内消费到的 Remote 虚拟鼠标输入快照。
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct RemoteFrameInput {
    pub motion: Vec2,
    pub scroll_lines: f32,
    pub held: [bool; 3],
    pub just_pressed: [bool; 3],
    pub just_released: [bool; 3],
}

impl RemoteFrameInput {
    pub fn pressed(&self, button: MouseButton) -> bool {
        RemoteMouseFeed::button_slot(button).is_some_and(|i| self.held[i])
    }

    pub fn just_pressed(&self, button: MouseButton) -> bool {
        RemoteMouseFeed::button_slot(button).is_some_and(|i| self.just_pressed[i])
    }

    pub fn just_released(&self, button: MouseButton) -> bool {
        RemoteMouseFeed::button_slot(button).is_some_and(|i| self.just_released[i])
    }

    pub fn has_activity(&self) -> bool {
        self.motion != Vec2::ZERO
            || self.scroll_lines.abs() > 1e-6
            || self.held.iter().any(|&v| v)
            || self.just_pressed.iter().any(|&v| v)
            || self.just_released.iter().any(|&v| v)
    }
}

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

/// 夹紧单帧时间步长，防止窗口拖动或偶发卡顿造成大步瞬移。
pub fn clamp_dt(delta_secs: f32, max_dt: f32) -> f32 {
    if !delta_secs.is_finite() || delta_secs <= 0.0 {
        return 0.0;
    }
    delta_secs.min(max_dt.max(0.0))
}

/// 判断任一 Shift 键是否按下。
pub fn shift_held(keys: &ButtonInput<KeyCode>) -> bool {
    keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight)
}

/// 判断任一 Ctrl 键是否按下。
pub fn ctrl_held(keys: &ButtonInput<KeyCode>) -> bool {
    keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight)
}

/// 计算 Shift / Ctrl 速度乘子；两者同时按住时相互抵消回 1.0。
pub fn speed_multiplier(keys: &ButtonInput<KeyCode>, settings: &CameraMotionSettings) -> f32 {
    match (shift_held(keys), ctrl_held(keys)) {
        (true, false) => settings.boost_multiplier,
        (false, true) => settings.slow_multiplier,
        _ => 1.0,
    }
}

/// 按当前消费端模式计算实际 WASDQE 移动速度（m/s）。
///
/// - 查看模式（`Inspect`）：随观察距离 `radius` 自适应缩放并夹紧在 `[min, max]` 内。
/// - 漫游模式（`Roam`）：使用恒定 `roam_speed`，完全与 `radius` 解耦。
pub fn effective_move_speed(
    mode: CameraControlMode,
    radius: f32,
    settings: &CameraMotionSettings,
    multiplier: f32,
) -> f32 {
    let base = match mode {
        CameraControlMode::Inspect => (radius.max(0.0) * settings.inspect_speed_factor)
            .clamp(settings.inspect_min_speed, settings.inspect_max_speed),
        CameraControlMode::Roam => settings.roam_speed,
    };
    base * multiplier
}

/// 把原始物理像素增量换算为 yaw/pitch 旋转弧度增量。
pub fn turn_radians(delta_px: Vec2, look_sensitivity: f32) -> Vec2 {
    delta_px * (BASE_RAD_PER_PHYSICAL_PX * look_sensitivity)
}

/// 把鼠标屏幕位移换算为 1:1 屏幕抓取的世界平移向量（只改 `target`）。
///
/// 采用主流 3D 视口“抓场景”符号：鼠标向右拖（`delta_px.x > 0`）场景向右移，
/// 即相机与 `target` 沿 `-cam_right` 移动；向下拖（`delta_px.y > 0`）沿 `+cam_up` 移动。
pub fn pan_world_offset(
    delta_px: Vec2,
    radius: f32,
    fov_y: f32,
    viewport_height_px: f32,
    cam_right: Vec3,
    cam_up: Vec3,
) -> Vec3 {
    if viewport_height_px <= 0.0 || !fov_y.is_finite() {
        return Vec3::ZERO;
    }
    let world_height = 2.0 * radius.max(0.0) * ops::tan(fov_y * 0.5);
    let world_per_px = world_height / viewport_height_px;
    (-cam_right * delta_px.x + cam_up * delta_px.y) * world_per_px
}

/// 漫游态滚轮实时调整基础移动速度（指数步进并夹紧在合法范围）。
pub fn apply_roam_wheel_speed(
    current_speed: f32,
    lines: f32,
    settings: &CameraMotionSettings,
) -> f32 {
    if lines == 0.0 {
        return current_speed;
    }
    (current_speed * ops::powf(settings.roam_wheel_step, lines))
        .clamp(*ROAM_SPEED_RANGE.start(), *ROAM_SPEED_RANGE.end())
}

/// 目标点可选指数平滑步进：
/// - `smoothing <= 0` 时直接返回 `desired`；
/// - 残余距离 `< SMOOTH_SNAP_EPSILON` 时立即贴合目标，避免持续写脏 Transform。
pub fn step_smoothed_target(current: Vec3, desired: Vec3, smoothing: f32, dt: f32) -> Vec3 {
    if smoothing <= 0.0 {
        return desired;
    }
    let diff = desired - current;
    if diff.length() < SMOOTH_SNAP_EPSILON {
        return desired;
    }
    let rate = SMOOTH_DECAY_RATE * (1.0 - smoothing.clamp(0.0, 0.95)).max(0.05);
    let alpha = 1.0 - ops::exp(-rate * dt.max(0.0));
    let next = current + diff * alpha;
    if (desired - next).length() < SMOOTH_SNAP_EPSILON {
        desired
    } else {
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_dt_caps_hitch_and_rejects_non_positive() {
        assert_eq!(clamp_dt(0.2, 0.1), 0.1);
        assert_eq!(clamp_dt(0.016, 0.1), 0.016);
        assert_eq!(clamp_dt(0.0, 0.1), 0.0);
        assert_eq!(clamp_dt(-1.0, 0.1), 0.0);
        assert_eq!(clamp_dt(f32::NAN, 0.1), 0.0);
    }

    #[test]
    fn roam_speed_is_decoupled_from_radius_while_inspect_adapts_and_clamps() {
        let settings = CameraMotionSettings::default();
        let s_near = effective_move_speed(CameraControlMode::Roam, 0.5, &settings, 1.0);
        let s_mid = effective_move_speed(CameraControlMode::Roam, 5.0, &settings, 1.0);
        let s_far = effective_move_speed(CameraControlMode::Roam, 2000.0, &settings, 1.0);
        assert_eq!(s_near, settings.roam_speed);
        assert_eq!(s_mid, settings.roam_speed);
        assert_eq!(s_far, settings.roam_speed);

        let i_near = effective_move_speed(CameraControlMode::Inspect, 0.5, &settings, 1.0);
        let i_mid = effective_move_speed(CameraControlMode::Inspect, 20.0, &settings, 1.0);
        let i_far = effective_move_speed(CameraControlMode::Inspect, 2000.0, &settings, 1.0);
        assert_eq!(i_near, settings.inspect_min_speed);
        assert!((i_mid - 10.0).abs() < 1e-4);
        assert_eq!(i_far, settings.inspect_max_speed);
    }

    #[test]
    fn speed_multiplier_handles_shift_ctrl_and_both() {
        let settings = CameraMotionSettings::default();
        let mut keys = ButtonInput::<KeyCode>::default();
        assert_eq!(speed_multiplier(&keys, &settings), 1.0);
        keys.press(KeyCode::ShiftLeft);
        assert_eq!(speed_multiplier(&keys, &settings), settings.boost_multiplier);
        keys.press(KeyCode::ControlLeft);
        assert_eq!(speed_multiplier(&keys, &settings), 1.0);
        keys.release(KeyCode::ShiftLeft);
        assert_eq!(speed_multiplier(&keys, &settings), settings.slow_multiplier);
    }

    #[test]
    fn pan_world_offset_matches_fov_1_to_1_grab_sign() {
        // fov = 90° => tan(45°) = 1.0 => world_height = 2 * radius = 20.0
        // viewport_height = 1000 px => 0.02 m/px; 向右拖 100px => -2.0 * X
        let off = pan_world_offset(
            Vec2::new(100.0, 50.0),
            10.0,
            std::f32::consts::FRAC_PI_2,
            1000.0,
            Vec3::X,
            Vec3::Y,
        );
        assert!((off - Vec3::new(-2.0, 1.0, 0.0)).length() < 1e-4);
    }

    #[test]
    fn arbiter_prioritizes_local_over_remote_until_cooldown_expires() {
        let mut arbiter = CameraInputArbiter::default();
        // 空闲时 Remote 可接管
        assert_eq!(
            arbiter.advance(0.016, false, false, true, 0.5),
            CameraInputSource::Remote
        );
        assert!(arbiter.allow_remote_this_frame);

        // 本地输入到达：立刻切 Local 并压制 Remote
        assert_eq!(
            arbiter.advance(0.016, true, false, true, 0.5),
            CameraInputSource::Local
        );
        assert!(!arbiter.allow_remote_this_frame);
        assert!(arbiter.is_local_active());

        // 冷却未过（经过 0.3s < 0.5s）：仍保持 Local 压制 Remote
        assert_eq!(
            arbiter.advance(0.3, false, false, true, 0.5),
            CameraInputSource::Local
        );
        assert!(!arbiter.allow_remote_this_frame);

        // 冷却过期（再过 0.25s）：Remote 恢复接管
        assert_eq!(
            arbiter.advance(0.25, false, false, true, 0.5),
            CameraInputSource::Remote
        );
        assert!(arbiter.allow_remote_this_frame);
    }

    #[test]
    fn remote_mouse_feed_first_move_has_no_jump_then_accumulates_delta() {
        let mut feed = RemoteMouseFeed::default();
        feed.record_move(DVec2::new(400.0, 300.0));
        let f0 = feed.take_frame();
        assert_eq!(f0.motion, Vec2::ZERO);

        feed.record_move(DVec2::new(450.0, 320.0));
        feed.record_move(DVec2::new(460.0, 310.0));
        let f1 = feed.take_frame();
        assert_eq!(f1.motion, Vec2::new(60.0, 10.0));
    }

    #[test]
    fn smoothing_snaps_to_desired_within_epsilon() {
        let desired = Vec3::new(1.0, 2.0, 3.0);
        // 关平滑直接贴合
        assert_eq!(step_smoothed_target(Vec3::ZERO, desired, 0.0, 0.016), desired);
        // 死区内直接贴合，防止长期微动
        let almost = desired - Vec3::new(5e-5, 0.0, 0.0);
        assert_eq!(step_smoothed_target(almost, desired, 0.5, 0.016), desired);
    }

    #[test]
    fn roam_wheel_adjusts_speed_exponentially_and_clamps() {
        let settings = CameraMotionSettings::default();
        let faster = apply_roam_wheel_speed(5.0, 2.0, &settings);
        assert!((faster - 5.0 * 1.15 * 1.15).abs() < 1e-4);
        let capped = apply_roam_wheel_speed(190.0, 10.0, &settings);
        assert_eq!(capped, *ROAM_SPEED_RANGE.end());
    }
}
