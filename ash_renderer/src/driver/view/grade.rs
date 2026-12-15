//! 显示域校色的帧侧输入：
//!
//! - [`update_tod_grade`]：太阳仰角（`SunOrbit`）→ 关键帧插值，写 [`TodGradeState`]；
//! - [`update_auto_wb`]：颜色校验 C 域的 CbCr 直方图 → 平滑后的白平衡增益，写
//!   [`AutoWbState`]。
//!
//! 两者都只读设置/场景、只写时域状态；真正写 GPU 由 [`crate::render::PostGpu::prepare`]
//! 统一完成（BRP / 面板与帧循环读同一份设置）。

use bevy::prelude::*;

use crate::render::{
    AutoWbState, ColorGradingSettings, ColorScopeReader, ColorScopeSettings, TodGradeState,
};
use crate::scene::SunOrbit;
use ash_macros::system;

/// TOD：每帧按太阳仰角插值。没有 `SunOrbit`（无太阳场景）时沿用上次仰角。
#[system]
pub(in crate::driver) fn update_tod_grade(
    mut tod: ResMut<TodGradeState>,
    settings: Res<ColorGradingSettings>,
    sun: Query<&SunOrbit>,
) {
    let elevation_deg = sun
        .single()
        .map(|orbit| orbit.elevation.to_degrees())
        .unwrap_or(tod.elevation_deg);
    tod.refresh(&settings.tod, elevation_deg);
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
