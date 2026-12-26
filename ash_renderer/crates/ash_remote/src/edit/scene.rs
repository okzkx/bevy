//! 场景直控方法族：`scene_tree`（层级树只读）、`set_transform`（写 Transform）、
//! `set_camera`（相机轨道给值）、`sun_get`/`sun_set`（太阳方位/仰角读改）。写侧
//! 全部直调 `ash_scene` 机制层封装，与视口鼠标交互共用同一实现。

use bevy::prelude::*;
use bevy_remote::{BrpError, BrpResult};
use serde_json::{json, Value};

use ash_macros::system;

use ash_scene::{
    apply_camera_command, apply_sun_rotation, apply_transform_edit, clamp_elevation,
    read_camera_orbit, CameraCommandError, CameraControlMode, CameraInputArbiter,
    CameraMotionSettings, CameraOrbit, CameraOrbitCommand, SunOrbit, TransformEdit,
    TransformEditError,
};

use crate::{
    common::params::{invalid_params, parse_params, parse_params_or_default},
    edit::scene_tree_query::handle_scene_tree,
};

/// `ash_renderer/scene_tree`：场景层级树只读查询，支持全树返回、版本缓存、懒展开、搜索筛选与祖先链查询。
#[system]
pub(crate) fn scene_tree(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    handle_scene_tree(params, world)
}

/// `ash_renderer/set_transform` 的请求参数：逐组可选（缺省 = 不动该组），
/// 与 [`TransformEdit`] 逐组 Option 同形状。欧拉角 YXZ 度数，与属性面板同口径。
#[derive(serde::Deserialize)]
struct SetTransformParams {
    entity: Entity,
    #[serde(default)]
    translation: Option<[f32; 3]>,
    #[serde(default)]
    rotation_euler_deg: Option<[f32; 3]>,
    #[serde(default)]
    scale: Option<[f32; 3]>,
}

/// `ash_renderer/set_transform`：写一个实体的 Transform（独占 &mut World 直调
/// [`apply_transform_edit`]，不排队不走 UI）。至少一组量必须出现；成功返回
/// 写后的读回值（客户端可拿它做写后读对账）。
#[system]
pub(crate) fn set_transform(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: SetTransformParams = parse_params(params, "params 缺失：需要 entity 与至少一组量")?;
    let edit = TransformEdit {
        translation: p.translation.map(Vec3::from_array),
        rotation_euler_deg: p.rotation_euler_deg.map(Vec3::from_array),
        scale: p.scale.map(Vec3::from_array),
    };
    if edit.translation.is_none() && edit.rotation_euler_deg.is_none() && edit.scale.is_none() {
        return Err(invalid_params(
            "至少一组量（translation / rotation_euler_deg / scale）",
        ));
    }
    apply_transform_edit(world, p.entity, edit).map_err(|e| match e {
        TransformEditError::EntityMissing => BrpError::entity_not_found(p.entity),
        TransformEditError::TransformMissing => {
            BrpError::component_not_present("Transform", p.entity)
        }
        TransformEditError::InvalidParams(msg) => invalid_params(msg),
    })?;
    // 刚写入成功，组件必在；查无 = 内部矛盾，回协议错误不 panic
    let t = world
        .get_entity(p.entity)
        .ok()
        .and_then(|er| er.get::<Transform>())
        .ok_or_else(|| {
            BrpError::internal("apply_transform_edit 成功后 Transform 缺席——状态矛盾")
        })?;
    let (yaw, pitch, roll) = t.rotation.to_euler(bevy::math::EulerRot::YXZ);
    Ok(json!({
        "entity": p.entity.to_string(),
        "transform": {
            "translation": [t.translation.x, t.translation.y, t.translation.z],
            "rotation_euler_deg": [yaw.to_degrees(), pitch.to_degrees(), roll.to_degrees()],
            "scale": [t.scale.x, t.scale.y, t.scale.z],
        },
    }))
}

/// `ash_renderer/set_camera` 的请求参数：逐项可选（缺省 = 不动该量），
/// 与 [`CameraOrbitCommand`] 同形状；zoom 与滚轮缩放同语义（<1 推近）。
#[derive(serde::Deserialize)]
struct SetCameraParams {
    #[serde(default)]
    target: Option<[f32; 3]>,
    #[serde(default)]
    yaw_deg: Option<f32>,
    #[serde(default)]
    pitch_deg: Option<f32>,
    #[serde(default)]
    radius: Option<f32>,
    #[serde(default)]
    zoom: Option<f32>,
    /// 强制覆写：设为 true 时无视本地键鼠优先权冷却窗；默认 false（遵循键鼠 > Remote）。
    #[serde(default)]
    force: bool,
}

fn camera_error_to_brp(e: CameraCommandError) -> BrpError {
    match e {
        CameraCommandError::NoCamera => {
            BrpError::component_error("World 里没有带 CameraOrbit 的相机")
        }
        CameraCommandError::AmbiguousCamera => {
            BrpError::component_error("World 里带 CameraOrbit 的相机不止一台，机位目标不明确")
        }
        CameraCommandError::InvalidParams(msg) => invalid_params(msg),
    }
}

fn orbit_json(orbit: &CameraOrbit) -> Value {
    json!({
        "target": [orbit.target.x, orbit.target.y, orbit.target.z],
        "yaw_deg": orbit.yaw.to_degrees(),
        "pitch_deg": orbit.pitch.to_degrees(),
        "radius": orbit.radius,
    })
}

fn camera_settings_json(s: &CameraMotionSettings) -> Value {
    json!({
        "mode": s.mode.as_str(),
        "roam_speed": s.roam_speed,
        "inspect_speed_factor": s.inspect_speed_factor,
        "inspect_min_speed": s.inspect_min_speed,
        "inspect_max_speed": s.inspect_max_speed,
        "boost_multiplier": s.boost_multiplier,
        "slow_multiplier": s.slow_multiplier,
        "look_sensitivity": s.look_sensitivity,
        "zoom_step": s.zoom_step,
        "roam_wheel_step": s.roam_wheel_step,
        "max_dt": s.max_dt,
        "smoothing": s.smoothing,
        "local_hold_secs": s.local_hold_secs,
    })
}

/// `ash_renderer/set_camera`：相机给值（轨道控制的 CLI 输入源，独占
/// &mut World 直调 [`apply_camera_command`]）。默认遵守“键鼠优先于 Remote”仲裁：
/// 本地键鼠活跃期间跳过覆写并回显当前轨道及 `blocked_by`；显式 `force: true` 可强制覆写。
#[system]
pub(crate) fn set_camera(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: SetCameraParams = parse_params(params, "params 缺失：需要至少一项给值")?;
    if p.target.is_none()
        && p.yaw_deg.is_none()
        && p.pitch_deg.is_none()
        && p.radius.is_none()
        && p.zoom.is_none()
    {
        return Err(invalid_params(
            "至少一项给值（target / yaw_deg / pitch_deg / radius / zoom）",
        ));
    }
    let local_active = world
        .get_resource::<CameraInputArbiter>()
        .is_some_and(CameraInputArbiter::is_local_active);
    if local_active && !p.force {
        let orbit = read_camera_orbit(world).map_err(camera_error_to_brp)?;
        return Ok(json!({
            "orbit": orbit_json(&orbit),
            "blocked_by": "local_input",
        }));
    }
    let cmd = CameraOrbitCommand {
        target: p.target.map(Vec3::from_array),
        yaw_deg: p.yaw_deg,
        pitch_deg: p.pitch_deg,
        radius: p.radius,
        zoom: p.zoom,
    };
    let orbit = apply_camera_command(world, cmd).map_err(camera_error_to_brp)?;
    if let Some(mut arbiter) = world.get_resource_mut::<CameraInputArbiter>() {
        arbiter.note_remote_command();
    }
    Ok(json!({
        "orbit": orbit_json(&orbit),
    }))
}

/// 供 `camera_get` 与 `editor_snapshot` 复用的相机快照序列化。
pub(crate) fn camera_snapshot_json(world: &mut World) -> Result<Value, BrpError> {
    let orbit = read_camera_orbit(world).map_err(camera_error_to_brp)?;
    let settings = world
        .get_resource::<CameraMotionSettings>()
        .copied()
        .unwrap_or_default();
    let arbiter = world
        .get_resource::<CameraInputArbiter>()
        .cloned()
        .unwrap_or_default();
    Ok(json!({
        "orbit": orbit_json(&orbit),
        "mode": settings.mode.as_str(),
        "settings": camera_settings_json(&settings),
        "active_source": arbiter.active_source.as_str(),
        "local_active": arbiter.is_local_active(),
        "local_hold_remaining": arbiter.local_hold_remaining,
        "local_dragging": arbiter.local_dragging,
        "dragging": arbiter.dragging_kind.map(|k| k.as_str()),
    }))
}

/// `ash_renderer/camera_get`：只读相机状态快照（轨道参数、当前模式、运动设置、
/// 活跃输入源、冷却余量与拖拽状态），与 `sun_get` 对称。
#[system]
pub(crate) fn camera_get(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    camera_snapshot_json(world)
}

/// `ash_renderer/camera_motion_set` 的请求参数（逐项可选，写回走统一范围夹紧）。
#[derive(serde::Deserialize, Default)]
struct CameraMotionSetParams {
    mode: Option<String>,
    roam_speed: Option<f32>,
    inspect_speed_factor: Option<f32>,
    inspect_min_speed: Option<f32>,
    inspect_max_speed: Option<f32>,
    boost_multiplier: Option<f32>,
    slow_multiplier: Option<f32>,
    look_sensitivity: Option<f32>,
    zoom_step: Option<f32>,
    roam_wheel_step: Option<f32>,
    max_dt: Option<f32>,
    smoothing: Option<f32>,
    local_hold_secs: Option<f32>,
    #[serde(default)]
    reset: bool,
}

/// `ash_renderer/camera_motion_set`：修改相机消费端模式与运动参数，复用
/// [`CameraMotionSettings`] 唯一参数真源与范围夹紧。
#[system]
pub(crate) fn camera_motion_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: CameraMotionSetParams = parse_params_or_default(params)?;
    let mode = match p.mode.as_deref() {
        Some(raw) => Some(
            CameraControlMode::parse(raw)
                .ok_or_else(|| invalid_params("mode 仅支持 inspect / roam"))?,
        ),
        None => None,
    };
    let numerics = [
        p.roam_speed,
        p.inspect_speed_factor,
        p.inspect_min_speed,
        p.inspect_max_speed,
        p.boost_multiplier,
        p.slow_multiplier,
        p.look_sensitivity,
        p.zoom_step,
        p.roam_wheel_step,
        p.max_dt,
        p.smoothing,
        p.local_hold_secs,
    ];
    if numerics.into_iter().flatten().any(|v| !v.is_finite()) {
        return Err(invalid_params("相机运动参数必须是有限数值"));
    }
    let has_mutation = p.reset || mode.is_some() || numerics.into_iter().any(|v| v.is_some());
    let snapshot = if has_mutation {
        let mut settings = world
            .get_resource_mut::<CameraMotionSettings>()
            .ok_or_else(|| BrpError::internal("CameraMotionSettings 资源缺席"))?;
        if p.reset {
            *settings = CameraMotionSettings::default();
        }
        if let Some(m) = mode {
            settings.mode = m;
        }
        if let Some(v) = p.roam_speed {
            settings.roam_speed = v;
        }
        if let Some(v) = p.inspect_speed_factor {
            settings.inspect_speed_factor = v;
        }
        if let Some(v) = p.inspect_min_speed {
            settings.inspect_min_speed = v;
        }
        if let Some(v) = p.inspect_max_speed {
            settings.inspect_max_speed = v;
        }
        if let Some(v) = p.boost_multiplier {
            settings.boost_multiplier = v;
        }
        if let Some(v) = p.slow_multiplier {
            settings.slow_multiplier = v;
        }
        if let Some(v) = p.look_sensitivity {
            settings.look_sensitivity = v;
        }
        if let Some(v) = p.zoom_step {
            settings.zoom_step = v;
        }
        if let Some(v) = p.roam_wheel_step {
            settings.roam_wheel_step = v;
        }
        if let Some(v) = p.max_dt {
            settings.max_dt = v;
        }
        if let Some(v) = p.smoothing {
            settings.smoothing = v;
        }
        if let Some(v) = p.local_hold_secs {
            settings.local_hold_secs = v;
        }
        settings.clamp_all();
        *settings
    } else {
        *world
            .get_resource::<CameraMotionSettings>()
            .ok_or_else(|| BrpError::internal("CameraMotionSettings 资源缺席"))?
    };
    Ok(json!({
        "mode": snapshot.mode.as_str(),
        "settings": camera_settings_json(&snapshot),
    }))
}

/// 方向光实体缺席 = 灯光装配问题（状态不可信，协议报 internal）。
fn no_sun() -> BrpError {
    BrpError::internal("方向光实体缺席——灯光装配未跑或实体被删")
}

/// 供 `sun_get` 与 `editor_snapshot` 复用的方向光快照序列化。
pub(crate) fn sun_snapshot_json(world: &mut World) -> Result<Value, BrpError> {
    let mut q = world.query::<(&SunOrbit, &GlobalTransform, &DirectionalLight)>();
    let mut iter = q.iter(world);
    let (orbit, tf, light) = iter.next().ok_or_else(no_sun)?;
    let light_count = 1 + iter.count();
    Ok(json!({
        "azimuth_deg": orbit.azimuth.to_degrees(),
        "elevation_deg": orbit.elevation.to_degrees(),
        "sun_dir": orbit.sun_dir().to_array(),
        "light_forward": tf.forward().to_array(),
        "illuminance": light.illuminance,
        "light_count": light_count,
    }))
}

/// `ash_renderer/sun_get`：方向光球坐标、实际前向与照度（lx）读数。
///
/// # Errors
/// 方向光实体缺席。
#[system]
pub(crate) fn sun_get(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    sun_snapshot_json(world)
}

/// `ash_renderer/sun_set` 参数（方位/仰角/照度可选，缺省项保持原值；`all_lights` 默认 false 兼容旧单灯语义）。
#[derive(serde::Deserialize, Default)]
struct SunSetParams {
    azimuth_deg: Option<f32>,
    elevation_deg: Option<f32>,
    illuminance: Option<f32>,
    #[serde(default)]
    all_lights: bool,
}

/// `ash_renderer/sun_set`：按方位角/仰角（度）及 illuminance（lx）改方向光，缺省项保持原值。
/// 写路径与中键拖拽共用 [`apply_sun_rotation`] 与仰角限位（[`clamp_elevation`]），
/// 两个入口不漂移；写后同帧生效。`all_lights: true` 时同步写全部方向光实体。
///
/// # Errors
/// 参数非法数值、方向光实体缺席。
#[system]
pub(crate) fn sun_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: SunSetParams = parse_params_or_default(params)?;
    if p.azimuth_deg.is_some_and(|a| !a.is_finite())
        || p.elevation_deg.is_some_and(|e| !e.is_finite())
    {
        return Err(invalid_params("azimuth_deg/elevation_deg 必须是有限数值"));
    }
    if p.illuminance.is_some_and(|v| !v.is_finite() || v < 0.0) {
        return Err(invalid_params("illuminance 必须是非负有限照度（lx）"));
    }
    if p.azimuth_deg.is_none()
        && p.elevation_deg.is_none()
        && p.illuminance.is_none()
        && !p.all_lights
    {
        let mut q = world.query::<(&SunOrbit, &DirectionalLight)>();
        let (orbit, light) = q.iter(world).next().ok_or_else(no_sun)?;
        return Ok(json!({
            "azimuth_deg": orbit.azimuth.to_degrees(),
            "elevation_deg": orbit.elevation.to_degrees(),
            "sun_dir": orbit.sun_dir().to_array(),
            "illuminance": light.illuminance,
            "all_lights": false,
            "updated_count": 0usize,
        }));
    }
    let mut q = world.query::<(&mut SunOrbit, &mut Transform, &mut DirectionalLight)>();
    let mut iter = q.iter_mut(world);
    let (first_orbit, first_tf, mut first_light) = iter.next().ok_or_else(no_sun)?;
    if let Some(illuminance) = p.illuminance {
        first_light.illuminance = illuminance;
    }
    let first_orbit = first_orbit.into_inner();
    if let Some(az) = p.azimuth_deg {
        first_orbit.azimuth = az.to_radians();
    }
    if let Some(el) = p.elevation_deg {
        first_orbit.elevation = clamp_elevation(el.to_radians());
    }
    apply_sun_rotation(first_orbit, first_tf.into_inner());
    let target_orbit = *first_orbit;
    let target_illuminance = first_light.illuminance;
    let mut updated_count = 1usize;
    if p.all_lights {
        for (mut orbit, mut tf, mut light) in iter {
            *orbit = target_orbit;
            apply_sun_rotation(&target_orbit, &mut tf);
            if let Some(illuminance) = p.illuminance {
                light.illuminance = illuminance;
            }
            updated_count += 1;
        }
    }
    Ok(json!({
        "azimuth_deg": target_orbit.azimuth.to_degrees(),
        "elevation_deg": target_orbit.elevation.to_degrees(),
        "sun_dir": target_orbit.sun_dir().to_array(),
        "illuminance": target_illuminance,
        "all_lights": p.all_lights,
        "updated_count": updated_count,
    }))
}
