mod camera_control;
mod camera_input_arbiter;
mod camera_motion_settings;
mod camera_orbit;
mod drag_session;
mod light_control;
mod pointer_capture;
mod remote_mouse_feed;

pub use camera_control::AshCameraControlPlugin;
pub use camera_input_arbiter::CameraInputArbiter;
pub use camera_motion_settings::{
    CameraControlMode, CameraDragKind, CameraInputSource, CameraMotionSettings,
    BOOST_MULTIPLIER_RANGE, INSPECT_SPEED_FACTOR_RANGE, LOCAL_HOLD_SECS_RANGE,
    LOOK_SENSITIVITY_RANGE, MAX_DT_RANGE, ROAM_SPEED_RANGE, ROAM_WHEEL_STEP_RANGE,
    SLOW_MULTIPLIER_RANGE, SMOOTHING_RANGE, ZOOM_STEP_RANGE,
};
pub(crate) use camera_orbit::{
    apply_camera_command, apply_orbit_command, read_camera_orbit, CameraCommandError,
    CameraOrbitCommand,
};
pub use camera_orbit::CameraOrbit;
pub use light_control::{
    apply_sun_rotation, clamp_elevation, sun_rotation, AshLightControlPlugin, SunOrbit,
};
pub use pointer_capture::{PointerCapture, PointerCaptureSet};
pub use remote_mouse_feed::RemoteMouseFeed;
