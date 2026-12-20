//! 显示域校色的帧侧输入：
//!
//! - [`update_tod_grade`]：太阳仰角（`SunOrbit`）→ 关键帧插值，写 [`TodGradeState`]；
//! - [`update_auto_wb`]：颜色校验 C 域的 CbCr 直方图 → 平滑后的白平衡增益，写
//!   [`AutoWbState`]。
//!
//! 两者都只读设置/场景、只写时域状态；真正写 GPU 由 [`crate::render::PostGpu::prepare`]
//! 统一完成（BRP / 面板与帧循环读同一份设置）。

use bevy::{camera::Camera, ecs::system::SystemParam, prelude::*};

use crate::common::error_syntax::OnceLog;
use crate::render::{
    gi_port, AutoWbState, ColorGradingSettings, ColorScopeReader, ColorScopeSettings, Context,
    GiSettings, PostGpu, RenderFeatureHost, TodGradeState,
};
use crate::scene::{InstanceLedger, StreamingLoadProgress, SunOrbit};
use ash_macros::system;

/// 紧凑室内/半室内流式场景包围盒最大边长启发阈值（米）。
const COMPACT_INDOOR_AABB_MAX_EXTENT: f32 = 80.0;

/// 供 `update_tod_grade` 感知流式几何完整度与相机是否处于紧凑场景包围盒内的组合参数。
#[derive(SystemParam)]
pub(in crate::driver) struct TodStreamingProbe<'w, 's> {
    stream_progress: Option<Res<'w, StreamingLoadProgress>>,
    ledger: Option<Res<'w, InstanceLedger>>,
    cameras: Query<'w, 's, &'static GlobalTransform, With<Camera>>,
}

/// TOD：每帧按太阳仰角插值，并按相机纯几何天空开放度平滑衰减封闭室内偏色。
/// 没有 `SunOrbit`（无太阳场景）时沿用上次仰角；关闭 GI 时退回全额室外权重。
#[system]
pub(in crate::driver) fn update_tod_grade(
    mut tod: ResMut<TodGradeState>,
    settings: Res<ColorGradingSettings>,
    sun: Query<&SunOrbit>,
    gi_settings: Res<GiSettings>,
    feature_host: Option<Res<RenderFeatureHost>>,
    probe: TodStreamingProbe,
    time: Res<Time>,
) {
    let elevation_deg = sun
        .single()
        .map(|orbit| orbit.elevation.to_degrees())
        .unwrap_or(tod.elevation_deg);
    let sky_openness = if !gi_settings.enabled {
        Some(1.0)
    } else {
        feature_host
            .as_deref()
            .and_then(gi_port::camera_sky_openness)
    };
    let stream_prog = probe.stream_progress.as_deref();
    let stream_meshes_pending = stream_prog
        .is_some_and(|p| p.active && (p.meshes_ready + p.meshes_failed < p.meshes_total));
    let ledger_geo_pending = probe
        .ledger
        .as_deref()
        .is_some_and(|l| l.assembly_pending() > 0 || l.stats.mesh_pending_dirty_rows > 0);
    let geometry_incomplete = stream_meshes_pending || ledger_geo_pending;
    let cam_pos = probe.cameras.iter().next().map(GlobalTransform::translation);
    let compact_indoor_hint = stream_prog
        .and_then(|p| p.scene_aabb)
        .is_some_and(|(mn, mx)| {
            (mx - mn).max_element() < COMPACT_INDOOR_AABB_MAX_EXTENT
                && cam_pos.is_some_and(|p| {
                    p.x >= mn.x
                        && p.x <= mx.x
                        && p.y >= mn.y
                        && p.y <= mx.y
                        && p.z >= mn.z
                        && p.z <= mx.z
                })
        });
    tod.refresh_for_streaming_state(
        &settings.tod,
        elevation_deg,
        sky_openness,
        time.delta_secs(),
        geometry_incomplete,
        compact_indoor_hint,
    );
}

/// 自动白平衡：读颜色校验最近一次快照的 CbCr 直方图，委托 [`AutoWbState::update`]
/// 完成氛围门控、限幅与时域平滑；总开关或自动开关关闭时复位。
#[system]
pub(in crate::driver) fn update_auto_wb(
    mut auto_wb: ResMut<AutoWbState>,
    settings: Res<ColorGradingSettings>,
    mut scope: ResMut<ColorScopeSettings>,
    reader: Res<ColorScopeReader>,
    tod: Res<TodGradeState>,
    time: Res<Time>,
) {
    auto_wb.update(
        &settings,
        &mut scope,
        reader.snapshot(),
        tod.elevation_deg,
        time.delta_secs(),
    );
}

/// 颜色校验测光回读：`ColorScopeSettings.enabled` 为真时按 [`ColorScopeReader`] 节流间隔
/// 在 `Last` 帧循环之后把最近一帧 bins 拷回 CPU；关闭持续采样但刚完成单帧采样（`once`）时
/// 立即强制回读一次，供下一帧 [`update_auto_wb`] 与颜色面板只读消费（解耦 `Update` 同步阻塞）。
#[system]
pub(in crate::driver) fn refresh_color_scope_snapshot(
    mut reader: ResMut<ColorScopeReader>,
    scope: Res<ColorScopeSettings>,
    post_gpu: Res<PostGpu>,
    ctx: Res<Context>,
    mut last_fetched_gpu_frame: Local<u64>,
    mut warned_readback: Local<OnceLog>,
) {
    let gpu_frame = post_gpu.color_scope_frame_index();
    let once_captured = !scope.enabled && gpu_frame != *last_fetched_gpu_frame;
    if !scope.enabled && !once_captured {
        return;
    }
    let force = once_captured;
    match post_gpu.refresh_color_scope(&ctx, &mut reader, force) {
        Ok(true) => *last_fetched_gpu_frame = gpu_frame,
        Ok(false) => {}
        Err(err) => {
            *last_fetched_gpu_frame = gpu_frame;
            warned_readback.log(|| warn!("颜色校验测光回读失败：{err}"));
        }
    }
}
