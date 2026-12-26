//! 自由观察相机运动参数真源（范围常量 + [`CameraMotionSettings`]）与查看/漫游双模式纯算法。

use std::ops::RangeInclusive;

use bevy::{
    input::{keyboard::KeyCode, ButtonInput},
    math::ops,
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

/// 非有限浮点先回退默认值再夹紧到合法区间，避免 `f32::clamp` 在 `NaN` 下触发 panic。
fn sanitize_clamp(v: f32, default: f32, range: RangeInclusive<f32>) -> f32 {
    let base = if v.is_finite() { v } else { default };
    base.clamp(*range.start(), *range.end())
}

impl CameraMotionSettings {
    /// 把全部数值参数夹紧到合法范围，非有限值安全回退默认项，绝不 panic。
    pub fn clamp_all(&mut self) {
        let def = Self::default();
        self.roam_speed = sanitize_clamp(self.roam_speed, def.roam_speed, ROAM_SPEED_RANGE);
        self.inspect_speed_factor = sanitize_clamp(
            self.inspect_speed_factor,
            def.inspect_speed_factor,
            INSPECT_SPEED_FACTOR_RANGE,
        );
        self.inspect_min_speed = sanitize_clamp(
            self.inspect_min_speed,
            def.inspect_min_speed,
            ROAM_SPEED_RANGE,
        );
        self.inspect_max_speed = sanitize_clamp(
            self.inspect_max_speed,
            def.inspect_max_speed,
            self.inspect_min_speed..=*ROAM_SPEED_RANGE.end(),
        );
        self.boost_multiplier = sanitize_clamp(
            self.boost_multiplier,
            def.boost_multiplier,
            BOOST_MULTIPLIER_RANGE,
        );
        self.slow_multiplier = sanitize_clamp(
            self.slow_multiplier,
            def.slow_multiplier,
            SLOW_MULTIPLIER_RANGE,
        );
        self.look_sensitivity = sanitize_clamp(
            self.look_sensitivity,
            def.look_sensitivity,
            LOOK_SENSITIVITY_RANGE,
        );
        self.zoom_step = sanitize_clamp(self.zoom_step, def.zoom_step, ZOOM_STEP_RANGE);
        self.roam_wheel_step = sanitize_clamp(
            self.roam_wheel_step,
            def.roam_wheel_step,
            ROAM_WHEEL_STEP_RANGE,
        );
        self.max_dt = sanitize_clamp(self.max_dt, def.max_dt, MAX_DT_RANGE);
        self.smoothing = sanitize_clamp(self.smoothing, def.smoothing, SMOOTHING_RANGE);
        self.local_hold_secs = sanitize_clamp(
            self.local_hold_secs,
            def.local_hold_secs,
            LOCAL_HOLD_SECS_RANGE,
        );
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

/// 目标点可选指数平滑步进：残余距离 `< SMOOTH_SNAP_EPSILON` 时立即贴合目标。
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
    fn smoothing_snaps_to_desired_within_epsilon() {
        let desired = Vec3::new(1.0, 2.0, 3.0);
        assert_eq!(step_smoothed_target(Vec3::ZERO, desired, 0.0, 0.016), desired);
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

    #[test]
    fn clamp_all_sanitizes_nan_and_infinity_without_panic() {
        let mut s = CameraMotionSettings {
            mode: CameraControlMode::Roam,
            roam_speed: f32::NAN,
            inspect_speed_factor: f32::INFINITY,
            inspect_min_speed: f32::NAN,
            inspect_max_speed: f32::NEG_INFINITY,
            boost_multiplier: f32::NAN,
            slow_multiplier: f32::INFINITY,
            look_sensitivity: f32::NAN,
            zoom_step: f32::NAN,
            roam_wheel_step: f32::NAN,
            max_dt: f32::NAN,
            smoothing: f32::NAN,
            local_hold_secs: f32::NAN,
        };
        s.clamp_all();
        assert!(s.roam_speed.is_finite() && ROAM_SPEED_RANGE.contains(&s.roam_speed));
        assert!(s.inspect_min_speed <= s.inspect_max_speed);
        assert!(s.smoothing.is_finite() && SMOOTHING_RANGE.contains(&s.smoothing));
        assert!(s.local_hold_secs.is_finite());
    }
}
