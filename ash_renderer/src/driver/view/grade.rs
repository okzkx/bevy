//! 显示域校色的帧侧输入（11.9）：
//!
//! - [`update_tod_grade`]：太阳仰角（`SunOrbit`）→ 关键帧插值，写 [`TodGradeState`]；
//! - [`update_auto_wb`]：颜色校验 C 域的 CbCr 直方图 → 平滑后的白平衡增益，写
//!   [`AutoWbState`]。
//!
//! 两者都只读设置/场景、只写时域状态；真正写 GPU 由 `prepare/post.rs` 的
//! `write_slot_ubos` 统一做（BRP/面板与帧循环读同一份设置）。

use bevy::prelude::*;

use crate::render::{
    estimate_cbcr, mood_gate, smooth_gain, target_wb_gain, AutoWbState, ColorGradingSettings,
    ColorScopeReader, ColorScopeSettings, TodGradeState,
};
use crate::scene::SunOrbit;
use ash_macros::system;

/// TOD：每帧按太阳仰角插值。没有 `SunOrbit`（无太阳场景）时沿用上次仰角。
///
/// `enabled = false` 时输出中性四元组（手调字段接管），但仰角仍更新——BRP 随时可读
/// 当前插值结果，开关切换不产生跳变。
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

/// 自动白平衡：读颜色校验最近一次快照的 CbCr 直方图，按氛围门控 + 限幅 + 时域平滑
/// 更新增益。总开关或自动开关关闭时复位（下次开启从 1 重新对齐）。
///
/// 门槛：颜色校验没采过样（`magic_ok == false`）不改状态——否则会用全零直方图把增益
/// 拉到"无校正"，白等一次收敛。
#[system]
pub(in crate::driver) fn update_auto_wb(
    mut auto_wb: ResMut<AutoWbState>,
    settings: Res<ColorGradingSettings>,
    mut scope: ResMut<ColorScopeSettings>,
    reader: Res<ColorScopeReader>,
    tod: Res<TodGradeState>,
    time: Res<Time>,
) {
    if !(settings.enabled && settings.auto_wb.enabled) {
        auto_wb.reset();
        return;
    }
    // 自动白平衡的数据源是 9.9 颜色校验的 C 域 bins；采样关着时 bins 永远为空。
    // 用户只开「自动白平衡」时不要求他再去找 9.9 的采样开关，这里单方向带开。
    if !scope.enabled {
        scope.enabled = true;
    }
    let Some(snapshot) = reader.snapshot() else {
        return;
    };
    if !snapshot.magic_ok() {
        return;
    }
    let Some((mean_cb, mean_cr, _samples)) = estimate_cbcr(snapshot.cbcr()) else {
        return;
    };
    auto_wb.mean_cb = mean_cb;
    auto_wb.mean_cr = mean_cr;
    let gate = mood_gate(tod.elevation_deg, &settings.auto_wb);
    let target = target_wb_gain(mean_cb, mean_cr, &settings.auto_wb, gate);
    let dt = time.delta_secs().clamp(1.0 / 240.0, 0.1);
    let _ = smooth_gain(&mut auto_wb, target, settings.auto_wb.rate, dt);
}
