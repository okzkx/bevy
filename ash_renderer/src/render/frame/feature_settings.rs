//! 渲染功能设置与诊断资源的统一注册入口：把原本分裂在 `driver/mod.rs` 与
//! `driver/vulkan_lifecycle.rs` 的全部 `*Settings` 与只读账面收口到这一张清单里。

use bevy::prelude::*;

use super::frame_sync_settings::FrameSyncSettings;
use crate::render::resident::render_mode::RenderMode;
use crate::render::passes::{
    debug_draw::{
        LightGizmoMarkerList, LightGizmoScreenHits, LightGizmoSettings, LightGizmoStats,
        OutlineSettings, OutlineStats,
    },
    gi::GiSettings,
    ibl::IblSettings,
    post::{
        AutoWbState, BloomSettings, ColorGradingSettings, ColorScopeReader, ColorScopeSettings,
        ExposureSettings, SmaaSettings, TodGradeState,
    },
    ray_tracing::RayTracingSettings,
    reflection::ReflectionSettings,
    shadow::ShadowSettings,
    sky::SkySettings,
    ssao::SsaoSettings,
    visibility::{
        CullDiagnostics, CullSettings, IndirectStats, LodDiagnostics, LodSettings,
        OcclusionDiagnostics, OcclusionSettings,
    },
};
use crate::render::stats::{
    frame_trace::FrameTrace, perf_ledger::PerfLedger, shader_reload_state::ShaderReloadState,
};

/// 注册全部渲染功能的纯数据设置与只读诊断资源（进程级，零 Vulkan 调用）。
///
/// `RayTracingSettings` 在此先按默认关闭占位，`init_vulkan` 探测到设备支持后会
/// 同步更新其 `enabled` 初值。
pub fn register_feature_settings(app: &mut App) {
    app
        // —— 可见性链 ——
        .init_resource::<CullSettings>()
        .init_resource::<CullDiagnostics>()
        .init_resource::<IndirectStats>()
        .init_resource::<OcclusionSettings>()
        .init_resource::<OcclusionDiagnostics>()
        .init_resource::<LodSettings>()
        .init_resource::<LodDiagnostics>()
        // —— 阴影 / 天空 / 环境光照 / 全局光照 ——
        .init_resource::<ShadowSettings>()
        .init_resource::<SkySettings>()
        .init_resource::<IblSettings>()
        .init_resource::<GiSettings>()
        .insert_resource(RayTracingSettings {
            enabled: false,
            view: 0,
            debug: false,
        })
        // —— 屏幕空间效果 ——
        .init_resource::<SsaoSettings>()
        .init_resource::<ReflectionSettings>()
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
