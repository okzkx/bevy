//! 基础层与末段调试壳纯数据设置及只读诊断资源的统一注册入口（特性层独立在 `feature_settings`，扩展层独立在 `ash_render_extensions`）。

use bevy::prelude::*;

use super::frame_sync_settings::FrameSyncSettings;
use crate::{
    debug_draw::{
        LightGizmoMarkerList, LightGizmoScreenHits, LightGizmoSettings, LightGizmoStats,
        OutlineSettings, OutlineStats,
    },
    post::{
        AutoWbState, BloomSettings, ColorGradingSettings, ColorScopeReader, ColorScopeSettings,
        ExposureSettings, SmaaSettings, TodGradeState,
    },
    ray_tracing::RayTracingSettings,
    visibility::{
        CullDiagnostics, CullSettings, IndirectStats, LodDiagnostics, LodSettings,
        OcclusionDiagnostics, OcclusionSettings,
    },
};
use ash_render_core::resident::render_mode::RenderMode;
use ash_render_core::stats::{
    frame_trace::FrameTrace, perf_ledger::PerfLedger, shader_reload_state::ShaderReloadState,
};

/// 注册基础层、末段调试壳与全局观测的纯数据设置及诊断资源（进程级，零 Vulkan 调用）。
///
/// `RayTracingSettings` 在此先按默认关闭占位，`init_vulkan` 探测到设备支持后会
/// 同步更新其 `enabled` 初值。
pub fn register_base_settings(app: &mut App) {
    app
        // —— 可见性链 ——
        .init_resource::<CullSettings>()
        .init_resource::<CullDiagnostics>()
        .init_resource::<IndirectStats>()
        .init_resource::<OcclusionSettings>()
        .init_resource::<OcclusionDiagnostics>()
        .init_resource::<LodSettings>()
        .init_resource::<LodDiagnostics>()
        // —— 光追基础底座 ——
        .insert_resource(RayTracingSettings {
            enabled: false,
            view: 0,
            debug: false,
        })
        // —— 后处理与校色 ——
        .init_resource::<BloomSettings>()
        .init_resource::<ExposureSettings>()
        .init_resource::<ColorScopeSettings>()
        .init_resource::<ColorScopeReader>()
        .init_resource::<ColorGradingSettings>()
        .init_resource::<AutoWbState>()
        .init_resource::<TodGradeState>()
        .init_resource::<SmaaSettings>()
        // —— 帧级设置与全局观测账面 ——
        .init_resource::<LightGizmoSettings>()
        .init_resource::<LightGizmoStats>()
        .init_resource::<LightGizmoMarkerList>()
        .init_resource::<LightGizmoScreenHits>()
        .init_resource::<OutlineSettings>()
        .init_resource::<OutlineStats>()
        .insert_resource(RenderMode::from_env())
        .init_resource::<FrameSyncSettings>()
        .init_resource::<PerfLedger>()
        .init_resource::<FrameTrace>()
        .init_resource::<ShaderReloadState>();
}
