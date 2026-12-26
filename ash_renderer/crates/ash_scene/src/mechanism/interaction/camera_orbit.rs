//! 轨道相机球坐标状态（[`CameraOrbit`]）、BRP 相机给值命令（[`CameraOrbitCommand`]）与纯姿态辅助函数。

use bevy::{
    camera::Camera,
    input::{keyboard::KeyCode, ButtonInput},
    math::ops,
    prelude::*,
};

/// 环绕距离限制；上限应与场景相机的远平面设置匹配。
pub(super) const MIN_ORBIT_RADIUS: f32 = 0.5;
pub(super) const MAX_ORBIT_RADIUS: f32 = 2000.0;

/// 俯仰限位：距极点留 1° 余量，`offset()` 里 `cos(pitch)` 恒非零，
/// `look_at` 的 `up=Y` 才不退化。
pub(super) const PITCH_LIMIT: f32 = 89.0f32.to_radians();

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
    pub fn offset(&self) -> Vec3 {
        let (sin_yaw, cos_yaw) = ops::sin_cos(self.yaw);
        let (sin_pitch, cos_pitch) = ops::sin_cos(self.pitch);
        self.radius * Vec3::new(sin_yaw * cos_pitch, sin_pitch, cos_yaw * cos_pitch)
    }

    /// 把轨道参数写回相机 Transform：位置 = target + offset，朝向对准 target。
    pub fn write_transform(&self, transform: &mut Transform) {
        transform.translation = self.target + self.offset();
        transform.look_at(self.target, Vec3::Y);
    }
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

/// 相机命令被拒的原因（多相机、无相机与非法参数分开报）。
#[derive(Debug)]
pub enum CameraCommandError {
    /// World 里没有带 [`CameraOrbit`] 的相机。
    NoCamera,
    /// 带相机实体不止一台（single_mut 拒绝），机位目标不明确。
    AmbiguousCamera,
    /// 命令参数含非有限值或非正 `radius` / `zoom`。
    InvalidParams(&'static str),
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

/// 应用一次 CLI/BRP 相机给值：先校验全部给定参数为有限合法数，再汇入统一球坐标写路径。
pub fn apply_camera_command(
    world: &mut World,
    cmd: CameraOrbitCommand,
) -> Result<CameraOrbit, CameraCommandError> {
    if cmd.target.is_some_and(|t| !t.is_finite()) {
        return Err(CameraCommandError::InvalidParams("target 必须为有限三维向量"));
    }
    if cmd.yaw_deg.is_some_and(|v| !v.is_finite()) {
        return Err(CameraCommandError::InvalidParams("yaw_deg 必须为有限数"));
    }
    if cmd.pitch_deg.is_some_and(|v| !v.is_finite()) {
        return Err(CameraCommandError::InvalidParams("pitch_deg 必须为有限数"));
    }
    if cmd.radius.is_some_and(|v| !v.is_finite() || v <= 0.0) {
        return Err(CameraCommandError::InvalidParams("radius 必须为正有限数"));
    }
    if cmd.zoom.is_some_and(|v| !v.is_finite() || v <= 0.0) {
        return Err(CameraCommandError::InvalidParams("zoom 必须为正有限数"));
    }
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
pub fn apply_orbit_command(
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
pub(super) fn look_rotate(orbit: &mut CameraOrbit, angle_delta: Vec2) {
    let position = orbit.target + orbit.offset();
    orbit.yaw -= angle_delta.x;
    orbit.pitch = (orbit.pitch + angle_delta.y).clamp(-PITCH_LIMIT, PITCH_LIMIT);
    orbit.target = position - orbit.offset();
}

/// 漫游平移向量（未归一）：WASD 沿视线系（forward = 视线方向），Q/E 世界升降。
/// 俯仰限位保证 forward 不与 Y 平行，right 不退化。
pub(super) fn fly_vector(forward: Vec3, keys: &ButtonInput<KeyCode>) -> Vec3 {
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
