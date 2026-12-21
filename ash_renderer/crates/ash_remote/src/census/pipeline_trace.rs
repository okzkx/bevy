//! 渲染管线逐段追踪 BRP 接口：`ash_renderer/pipeline_trace`。
//!
//! 直接消费 `ash_render_core` 单一真源 [`FRAME_STAGES`] 与本帧 [`FrameTrace`]，
//! 零副作用输出 ①～⑪ 主阶段与全部子步骤、四层语义归属、五态录制状态、已打点 GPU 耗时、
//! 开关绑定当前值、`feature_passes` 托管通道清单及光源 Gizmo/选中描边摘要。

use bevy::prelude::*;
use bevy_remote::{BrpError, BrpResult};
use serde_json::{json, Value};

use ash_macros::system;

use ash_render_base::{
    BloomSettings, ColorScopeSettings, CullSettings, LightGizmoSettings, OcclusionSettings,
    OutlineSettings, OutlineStats, RayTracingSettings, SmaaSettings,
};
use ash_render_core::{
    FrameTrace, LodSettings, PerfLedger, RenderMode, RenderPackTier, SegmentId, StageControl,
    StageDetailPage, StageGroup, StageToggle, TraceState, FRAME_STAGES,
};
use ash_render_features::{
    GiSettings, IblSettings, ReflectionSettings, ShadowSettings, SkySettings, SsaoSettings,
};

fn segment_id_key(id: SegmentId) -> &'static str {
    match id {
        SegmentId::FrameStart => "frame_start",
        SegmentId::ComputeTotal => "compute_total",
        SegmentId::Ibl => "ibl",
        SegmentId::RayTracingTlas => "ray_tracing_tlas",
        SegmentId::RayTracingDebug => "ray_tracing_debug",
        SegmentId::FrustumCull => "frustum_cull",
        SegmentId::HiZOcclusion => "hiz_occlusion",
        SegmentId::Lod => "lod",
        SegmentId::Indirect => "indirect",
        SegmentId::ShadowCommands => "shadow_commands",
        SegmentId::ClusterBuild => "cluster_build",
        SegmentId::TransparentCollect => "transparent_collect",
        SegmentId::ShadowDepth => "shadow_depth",
        SegmentId::GBuffer => "gbuffer",
        SegmentId::Scgi => "scgi",
        SegmentId::Ssao => "ssao",
        SegmentId::ScreenShadow => "screen_shadow",
        SegmentId::Composite => "composite",
        SegmentId::SubSky => "sub_sky",
        SegmentId::Ssr => "ssr",
        SegmentId::TransparentForward => "transparent_forward",
        SegmentId::HiZReduce => "hiz_reduce",
        SegmentId::Bloom => "bloom",
        SegmentId::PostProcess => "post_process",
        SegmentId::SubExposure => "sub_exposure",
        SegmentId::SubColorScope => "sub_color_scope",
        SegmentId::SubTonemap => "sub_tonemap",
        SegmentId::SubSmaa => "sub_smaa",
        SegmentId::DebugOverlay => "debug_overlay",
        SegmentId::Submit => "submit",
    }
}

fn tier_key_and_label(tier: RenderPackTier) -> (&'static str, &'static str) {
    match tier {
        RenderPackTier::Base => ("base", "基础"),
        RenderPackTier::Feature => ("feature", "特性"),
        RenderPackTier::Extension => ("extension", "扩展"),
        RenderPackTier::DebugShell => ("debug_shell", "工具"),
    }
}

fn group_key(group: StageGroup) -> &'static str {
    match group {
        StageGroup::TopLevel => "top_level",
        StageGroup::ComputeSub => "compute_sub",
        StageGroup::CompositeSub => "composite_sub",
        StageGroup::PostSub => "post_sub",
    }
}

fn state_key(state: TraceState) -> &'static str {
    match state {
        TraceState::Recorded => "recorded",
        TraceState::Disabled => "disabled",
        TraceState::AutoSkipped => "auto_skipped",
        TraceState::NotReady => "not_ready",
        TraceState::Unknown => "unknown",
    }
}

fn toggle_key(toggle: StageToggle) -> &'static str {
    match toggle {
        StageToggle::Ibl => "ibl",
        StageToggle::RayTracingTlas => "ray_tracing_tlas",
        StageToggle::RayTracingDebug => "ray_tracing_debug",
        StageToggle::Cull => "cull",
        StageToggle::Occlusion => "occlusion",
        StageToggle::Lod => "lod",
        StageToggle::Shadow => "shadow",
        StageToggle::Gi => "gi",
        StageToggle::Ssao => "ssao",
        StageToggle::Ssr => "ssr",
        StageToggle::Bloom => "bloom",
        StageToggle::Sky => "sky",
        StageToggle::ColorScope => "color_scope",
        StageToggle::Tonemap => "tonemap",
        StageToggle::Smaa => "smaa",
    }
}

fn detail_page_key(page: StageDetailPage) -> &'static str {
    match page {
        StageDetailPage::Culling => "culling",
        StageDetailPage::Shading => "shading",
        StageDetailPage::Shadow => "shadow",
        StageDetailPage::Gi => "gi",
        StageDetailPage::Ssao => "ssao",
        StageDetailPage::Ssr => "ssr",
        StageDetailPage::Sky => "sky",
        StageDetailPage::Post => "post",
        StageDetailPage::Color => "color",
        StageDetailPage::RayTracing => "ray_tracing",
    }
}

fn read_toggle_value(world: &World, toggle: StageToggle) -> Option<bool> {
    match toggle {
        StageToggle::Ibl => world.get_resource::<IblSettings>().map(|s| s.enabled),
        StageToggle::RayTracingTlas => world
            .get_resource::<RayTracingSettings>()
            .map(|s| s.enabled),
        StageToggle::RayTracingDebug => world.get_resource::<RayTracingSettings>().map(|s| s.debug),
        StageToggle::Cull => world.get_resource::<CullSettings>().map(|s| s.enabled),
        StageToggle::Occlusion => world.get_resource::<OcclusionSettings>().map(|s| s.enabled),
        StageToggle::Lod => world.get_resource::<LodSettings>().map(|s| s.enabled),
        StageToggle::Shadow => world.get_resource::<ShadowSettings>().map(|s| s.enabled),
        StageToggle::Gi => world.get_resource::<GiSettings>().map(|s| s.enabled),
        StageToggle::Ssao => world.get_resource::<SsaoSettings>().map(|s| s.enabled),
        StageToggle::Ssr => world
            .get_resource::<ReflectionSettings>()
            .map(|s| s.enabled),
        StageToggle::Bloom => world.get_resource::<BloomSettings>().map(|s| s.enabled),
        StageToggle::Sky => world.get_resource::<SkySettings>().map(|s| s.enabled),
        StageToggle::ColorScope => world
            .get_resource::<ColorScopeSettings>()
            .map(|s| s.enabled),
        StageToggle::Tonemap => world.get_resource::<BloomSettings>().map(|s| s.tonemap),
        StageToggle::Smaa => world.get_resource::<SmaaSettings>().map(|s| s.enabled),
    }
}

/// 序列化整帧管线追踪快照（供 `pipeline_trace` 与 `editor_snapshot` 复用）。
pub(crate) fn pipeline_trace_json(world: &World) -> Result<Value, BrpError> {
    let trace = world
        .get_resource::<FrameTrace>()
        .ok_or_else(|| BrpError::internal("资源缺席：FrameTrace"))?;
    let gpu_total_ms = world
        .get_resource::<PerfLedger>()
        .and_then(|p| p.latest())
        .map(|s| s.gpu_total_ms);
    let render_mode = world
        .get_resource::<RenderMode>()
        .map(|m| m.label())
        .unwrap_or("filament");

    let stages: Vec<Value> = FRAME_STAGES
        .iter()
        .map(|spec| {
            let status = trace.status(spec.id);
            let (tier, tier_label) = tier_key_and_label(spec.tier);
            let (control_kind, control_note, toggle, toggle_enabled) = match spec.control {
                StageControl::Toggle(t) => (
                    "toggle",
                    None,
                    Some(toggle_key(t)),
                    read_toggle_value(world, t),
                ),
                StageControl::AlwaysOn(reason) => ("always_on", Some(reason), None, None),
                StageControl::Auto(note) => ("auto", Some(note), None, None),
            };
            json!({
                "id": segment_id_key(spec.id),
                "label": spec.label,
                "tier": tier,
                "tier_label": tier_label,
                "group": group_key(spec.group),
                "expand_group": spec.expand_group.map(group_key),
                "is_sub": spec.id.is_sub(),
                "state": state_key(status.state),
                "state_label": status.state.label(),
                "glyph": status.state.glyph(),
                "reason": status.reason,
                "ms": status.ms,
                "control_kind": control_kind,
                "control_note": control_note,
                "toggle": toggle,
                "toggle_enabled": toggle_enabled,
                "detail_page": spec.detail_page.map(detail_page_key),
            })
        })
        .collect();

    let feature_passes: Vec<Value> = trace
        .feature_passes()
        .iter()
        .map(|item| {
            let (tier, tier_label) = tier_key_and_label(item.tier);
            json!({
                "feature_id": item.feature_id,
                "feature_label": item.feature_label,
                "tier": tier,
                "tier_label": tier_label,
                "state": state_key(item.state),
                "state_label": item.state.label(),
                "glyph": item.state.glyph(),
                "reason": item.reason,
                "pass_count": item.pass_count,
                "first_event": item.first_event,
            })
        })
        .collect();

    let light_gizmo_enabled = world
        .get_resource::<LightGizmoSettings>()
        .map(|s| s.enabled)
        .unwrap_or(false);
    let outline = world.get_resource::<OutlineSettings>().map(|s| {
        let stats = world
            .get_resource::<OutlineStats>()
            .copied()
            .unwrap_or_default();
        json!({
            "enabled": s.enabled,
            "width_px": s.width_px,
            "occluded_alpha": s.occluded_alpha,
            "color_srgb": s.color_srgb,
            "active": stats.active,
            "drawn_primitives": stats.drawn_primitives,
        })
    });

    Ok(json!({
        "frame_no": trace.frame_no(),
        "recorded_count": trace.recorded_count(),
        "gpu_total_ms": gpu_total_ms,
        "render_mode": render_mode,
        "stages": stages,
        "feature_passes": feature_passes,
        "light_gizmo_enabled": light_gizmo_enabled,
        "outline": outline,
    }))
}

/// `ash_renderer/pipeline_trace`：只读整帧渲染管线链与托管通道快照。
#[system]
pub(crate) fn pipeline_trace(In(_params): In<Option<Value>>, world: &World) -> BrpResult {
    pipeline_trace_json(world)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash_render_core::FeaturePassTrace;

    #[test]
    fn serializes_all_frame_stages_and_feature_passes() {
        let mut world = World::new();
        let mut trace = FrameTrace::default();
        trace.begin_frame();
        trace.mark(SegmentId::GBuffer, TraceState::Recorded);
        trace.set_ms(SegmentId::GBuffer, 1.25);
        trace.mark_reason(SegmentId::Ssr, TraceState::Disabled, "off");
        trace.push_feature_pass(FeaturePassTrace {
            feature_id: "ssao",
            feature_label: "SSAO",
            tier: RenderPackTier::Feature,
            state: TraceState::Recorded,
            reason: None,
            pass_count: 2,
            first_event: Some("SSAO"),
        });
        world.insert_resource(trace);
        world.insert_resource(RenderMode::Lambert);
        world.insert_resource(BloomSettings::default());
        world.insert_resource(SmaaSettings::default());
        world.insert_resource(GiSettings::default());

        let v = pipeline_trace_json(&world).expect("应成功序列化");
        assert_eq!(v["frame_no"], 1);
        assert_eq!(v["render_mode"], "filament");
        let stages = v["stages"].as_array().expect("stages 应为数组");
        assert_eq!(stages.len(), FRAME_STAGES.len());
        let gbuf = stages
            .iter()
            .find(|s| s["id"] == "gbuffer")
            .expect("应包含 gbuffer");
        assert_eq!(gbuf["state"], "recorded");
        assert_eq!(gbuf["ms"], 1.25);
        let ssr = stages
            .iter()
            .find(|s| s["id"] == "ssr")
            .expect("应包含 ssr");
        assert_eq!(ssr["state"], "disabled");
        assert_eq!(ssr["reason"], "off");
        assert_eq!(v["feature_passes"].as_array().unwrap().len(), 1);
        assert_eq!(v["feature_passes"][0]["feature_id"], "ssao");
    }
}
