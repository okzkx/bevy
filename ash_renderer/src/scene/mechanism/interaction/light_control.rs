//! 中键拖动控制方向光；状态由灯光实体上的 [`SunOrbit`] 保存，BRP 与拖拽共用写回路径。
//! Update 写 Transform，传播后由 Last 的帧循环读取；输入仲裁由 PointerCapture 与
//! CameraInputArbiter 共同提供：裸中键归太阳旋转，Shift+中键归相机平移（按下瞬间锁死归属）。
//! 旋转消费原始鼠标增量，拖出窗口不丢增量、失焦自动复位。

use bevy::{
    ecs::system::SystemParam,
    input::{
        keyboard::KeyCode,
        mouse::{AccumulatedMouseMotion, MouseButton},
        ButtonInput,
    },
    light::DirectionalLight,
    math::ops,
    prelude::*,
    window::{PrimaryWindow, Window, WindowFocused},
};

use crate::common::error_syntax::OnceLog;

use super::camera_control::{active_window, CameraControlSet};
use super::camera_input_arbiter::CameraInputArbiter;
use super::camera_motion_settings::{
    shift_held, turn_radians, CameraMotionSettings, MiddleButtonOwner,
};
use super::camera_orbit::CameraOrbit;
use super::drag_session::{DragSession, FramePointerContext};
use super::pointer_capture::{PointerCapture, PointerCaptureSet};
use super::remote_mouse_feed::RemoteMouseFeed;

use ash_macros::system;

/// 仰角限制为地平线至距天顶 1°；避免 `look_at` 的 up=Y 退化。
const MIN_SUN_ELEVATION: f32 = 0.0;
const MAX_SUN_ELEVATION: f32 = 89.0f32.to_radians();

/// 将仰角限制在地平线与天顶余量之间。
pub fn clamp_elevation(elevation: f32) -> f32 {
    elevation.clamp(MIN_SUN_ELEVATION, MAX_SUN_ELEVATION)
}

/// 方向光实体携带的太阳方位角与仰角状态。
#[derive(Component, Debug, Clone, Copy)]
pub struct SunOrbit {
    /// 太阳方位角（rad，绕 +Y）：0 = 太阳在 +Z 侧，增加 = +Z 向 +X（俯视顺时针）。
    pub azimuth: f32,
    /// 太阳仰角（rad）：0 = 在地平线，上限 [`MAX_SUN_ELEVATION`]。
    pub elevation: f32,
}

impl SunOrbit {
    /// 从场景指向太阳的方向反解球坐标；零向量回落为 +Z 侧地平线。
    pub fn from_dir(sun_dir: Vec3) -> Self {
        let d = sun_dir.normalize_or_zero();
        Self {
            azimuth: ops::atan2(d.x, d.z),
            elevation: ops::asin(d.y.clamp(-1.0, 1.0)),
        }
    }

    pub(crate) fn sun_dir(&self) -> Vec3 {
        let (sin_az, cos_az) = ops::sin_cos(self.azimuth);
        let (sin_el, cos_el) = ops::sin_cos(self.elevation);
        Vec3::new(sin_az * cos_el, sin_el, cos_az * cos_el)
    }
}

/// 按相机右轴和上轴旋转太阳方向，再回写球坐标并限制仰角。
fn light_rotate(orbit: &mut SunOrbit, angle: Vec2, cam_right: Vec3, cam_up: Vec3) {
    let d = orbit.sun_dir();
    let d = Quat::from_axis_angle(cam_up, angle.x) * d;
    let d = Quat::from_axis_angle(cam_right, angle.y) * d;
    *orbit = SunOrbit::from_dir(d);
    orbit.elevation = clamp_elevation(orbit.elevation);
}

/// 方向光沿实体 forward 照射，因此朝向设为太阳方向的反向。
pub fn apply_sun_rotation(orbit: &SunOrbit, transform: &mut Transform) {
    transform.look_at(-orbit.sun_dir(), Vec3::Y);
}

/// 方向光实体应有的旋转（`+Z` = 指向太阳，`forward` = 背向太阳）。
///
/// 与 [`apply_sun_rotation`] 共用同一 `look_at` 口径：面板/BRP 写回、overlay 灯盘读数
/// 与场景实际照射方向必须同源，不能各自算一份。
pub fn sun_rotation(orbit: &SunOrbit) -> Quat {
    let mut transform = Transform::IDENTITY;
    apply_sun_rotation(orbit, &mut transform);
    transform.rotation
}

/// 注册日光控制系统及指针仲裁资源。
pub struct AshLightControlPlugin;

impl Plugin for AshLightControlPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PointerCapture>()
            .init_resource::<CameraMotionSettings>()
            .init_resource::<CameraInputArbiter>()
            .init_resource::<RemoteMouseFeed>()
            .add_systems(
                Update,
                light_control
                    .after(PointerCaptureSet)
                    .after(CameraControlSet),
            );
    }
}

/// 日光控制消费的窗口、输入与仲裁参数束。
#[derive(SystemParam)]
struct LightControlInput<'w, 's> {
    windows: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
    focus_events: MessageReader<'w, 's, WindowFocused>,
    mouse: Res<'w, ButtonInput<MouseButton>>,
    raw_motion: Res<'w, AccumulatedMouseMotion>,
    keys: Res<'w, ButtonInput<KeyCode>>,
    capture: Res<'w, PointerCapture>,
    settings: Res<'w, CameraMotionSettings>,
    arbiter: ResMut<'w, CameraInputArbiter>,
}

/// Update 中处理日光拖动并将方向写回 Transform；裸中键接管，避让 Shift+中键相机平移。
#[system]
fn light_control(
    mut input: LightControlInput,
    cams: Query<&GlobalTransform, (With<Camera>, With<CameraOrbit>)>,
    mut lights: Query<(&mut Transform, &mut SunOrbit), With<DirectionalLight>>,
    mut session: Local<DragSession>,
    mut engaged: Local<OnceLog>,
) {
    let mut focus_lost = false;
    for ev in input.focus_events.read() {
        if !ev.focused {
            focus_lost = true;
        }
    }

    // 主窗口缺席、最小化或失焦时取消拖拽会话。
    let Some(window) = active_window(&input.windows) else {
        session.reset();
        return;
    };
    if focus_lost {
        session.reset();
        return;
    }

    let focused = window.focused;
    let remote = input.arbiter.frame_remote;
    let allow_remote = input.arbiter.allow_remote_this_frame;
    let shift = shift_held(&input.keys);
    let middle_jp_local = focused
        && input.mouse.just_pressed(MouseButton::Middle)
        && !remote.just_pressed(MouseButton::Middle);
    let middle_jp_remote = allow_remote && remote.just_pressed(MouseButton::Middle);

    // 按下裸中键且未被相机平移锁走时，锁定为日光旋转。
    if (middle_jp_local || middle_jp_remote)
        && !input.capture.over_ui
        && !shift
        && input.arbiter.middle_owner.is_none()
    {
        input.arbiter.middle_owner = Some(MiddleButtonOwner::LightOrbit);
    }

    let local_motion = if focused {
        input.raw_motion.delta
    } else {
        Vec2::ZERO
    };
    let pointer_ctx = FramePointerContext {
        mouse: &input.mouse,
        remote: &remote,
        focused,
        over_ui: input.capture.over_ui,
        allow_remote,
        local_motion,
    };

    let light_allowed = input.arbiter.middle_owner == Some(MiddleButtonOwner::LightOrbit);
    session.track(&pointer_ctx, MouseButton::Middle, light_allowed);

    if input.arbiter.middle_owner == Some(MiddleButtonOwner::LightOrbit) && !session.is_active() {
        input.arbiter.middle_owner = None;
    }

    // 原始像素增量转角位移；旋转轴使用上一帧传播的相机右轴和上轴。
    if let Some(delta) = session.drag_delta(&pointer_ctx, MouseButton::Middle)
        && delta != Vec2::ZERO
    {
        let angle = turn_radians(delta, input.settings.look_sensitivity);
        let (cam_right, cam_up) = cams
            .iter()
            .next()
            .map_or((Vec3::X, Vec3::Y), |tf| (*tf.right(), *tf.up()));
        for (transform, orbit) in &mut lights {
            let transform = transform.into_inner();
            let orbit = orbit.into_inner();
            light_rotate(orbit, angle, cam_right, cam_up);
            apply_sun_rotation(orbit, transform);
        }
    }

    if session.is_active()
        && let Ok((_, orbit)) = lights.single()
    {
        engaged.log(|| {
            info!(
                "日光控制首次接管：太阳方位 {:.1}° / 仰角 {:.1}°（裸中键拖拽旋转日光已生效）",
                orbit.azimuth.to_degrees(),
                orbit.elevation.to_degrees(),
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 球坐标 ↔ 方向往返：from_dir 反解后 sun_dir 复原同一方向。
    #[test]
    fn from_dir_sun_dir_roundtrip() {
        let dir = Vec3::new(0.405, 0.206, 0.891);
        let orbit = SunOrbit::from_dir(dir);
        let back = orbit.sun_dir();
        assert!(
            (back - dir.normalize()).length() < 1e-4,
            "往返应复原方向，实际 {back:?}"
        );
    }

    /// 平视相机下向右拖动，太阳沿屏幕右侧移动且仰角不变。
    #[test]
    fn drag_right_moves_sun_screen_right_level_camera() {
        let mut orbit = SunOrbit {
            azimuth: 0.0,
            elevation: 0.5,
        };
        let d0 = orbit.sun_dir();
        light_rotate(&mut orbit, Vec2::new(1.0, 0.0), Vec3::X, Vec3::Y);
        let d1 = orbit.sun_dir();
        assert!((d1 - d0).dot(Vec3::X) > 0.0, "右拖太阳应向屏右移动");
        assert!((orbit.elevation - 0.5).abs() < 1e-4, "水平拖不该动仰角");
    }

    /// 平视相机下拖 = 太阳降低，且夹在地平线不再往下。
    #[test]
    fn drag_down_lowers_sun_clamped_at_horizon() {
        let mut orbit = SunOrbit {
            azimuth: 0.0,
            elevation: 0.3,
        };
        light_rotate(&mut orbit, Vec2::new(0.0, 0.5), Vec3::X, Vec3::Y);
        assert!(
            orbit.elevation < 0.3,
            "下拖仰角应下降，实际 {}",
            orbit.elevation
        );
        light_rotate(&mut orbit, Vec2::new(0.0, 1.0), Vec3::X, Vec3::Y);
        assert_eq!(orbit.elevation, MIN_SUN_ELEVATION, "仰角应夹在地平线");
    }

    /// 俯视相机右拖时，天顶附近的太阳仍应向屏幕右侧移动。
    #[test]
    fn drag_right_moves_sun_screen_right_topdown_camera() {
        let mut orbit = SunOrbit {
            azimuth: 0.0,
            elevation: 1.4,
        };
        let d0 = orbit.sun_dir();
        light_rotate(&mut orbit, Vec2::new(1.0, 0.0), Vec3::X, -Vec3::Z);
        let d1 = orbit.sun_dir();
        assert!(
            (d1 - d0).dot(Vec3::X) > 0.0,
            "俯视机位右拖太阳应向屏右移动，d0={d0:?} d1={d1:?}"
        );
    }

    /// 写回朝向：灯光 forward = 太阳方向的反向（沿 forward 照射语义）。
    #[test]
    fn apply_sun_rotation_points_forward_away_from_sun() {
        let orbit = SunOrbit {
            azimuth: 0.7,
            elevation: 0.6,
        };
        let mut tf = Transform::IDENTITY;
        apply_sun_rotation(&orbit, &mut tf);
        assert!((*tf.forward() + orbit.sun_dir()).length() < 1e-4);
    }
}
