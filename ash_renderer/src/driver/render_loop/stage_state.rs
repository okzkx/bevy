//! `draw_frame` 四阶段之间传递的结构化中间态与追踪落账辅助：
//! [`ScenePrepared`]（阶段 1 产出）、[`PreparedFeatures`]（阶段 2 产出）、
//! [`FrameOutcomes`]（追踪自报汇总）及纯函数契约工具。

use bevy::prelude::*;

use crate::{
    common::error_syntax::ResultTierExt,
    driver::{
        render_loop::prepare::{ShadowPlan, UiDrawOutput},
        view::{FrameLight, FrameView},
    },
    render::{
        debug_draw_prep::{DebugLineDraw, OutlineFrameDraw},
        visibility_prep::{CullDraw, IndirectDraw, LodDraw, OcclusionDraw},
        ClusterBuildDraw, DescSet, FrameSample, FrameTrace, GiFrameDraw, GiSettings, IblBakePlan,
        IblSettings, InstanceTable, PostPrepared, RayTracingFrameDraw, ReflectionFrameDraw,
        ReflectionSubmitted, RenderMode, SegmentId, SegmentOutcome, ShadowDebugMode,
        ShadowFrameDraw, SkySettings, SsaoFrameDraw, TraceState, TransparentFrame,
        VisibilityRingOps,
    },
};

/// 阶段 1（`prepare_scene_and_ubos`）的聚合产出：相机/灯光/IBL/阴影计划、单一权威
/// `scene_clean` 与四环写入元数据。
pub(super) struct ScenePrepared {
    pub(super) view: FrameView,
    pub(super) light: FrameLight,
    pub(super) render_mode: RenderMode,
    pub(super) display_mode: RenderMode,
    pub(super) ibl_plan: IblBakePlan,
    pub(super) shadow_plan: ShadowPlan,
    pub(super) scene_aabb: Option<(Vec3, Vec3)>,
    pub(super) scene_extents: Vec3,
    pub(super) scene_clean: bool,
    pub(super) model_only: bool,
    pub(super) lod_pending: bool,
    pub(super) dirty_models: Vec<Entity>,
    pub(super) emissive_changed_slots: Vec<u32>,
    pub(super) pending_rows: usize,
    pub(super) indirect_count: u32,
    pub(super) has_transparent_material: bool,
    pub(super) clear_lod_slots: Vec<u32>,
}

/// 各功能段自报追踪结论的集中快照（传给阶段 4 `record_frame_trace`）。
#[derive(Clone, Copy, Debug)]
pub(super) struct FrameOutcomes {
    pub(super) trace_ibl_bake: bool,
    pub(super) render_mode: RenderMode,
    pub(super) rt_tlas: SegmentOutcome,
    pub(super) rt_debug: SegmentOutcome,
    pub(super) frustum_cull: SegmentOutcome,
    pub(super) occlusion: SegmentOutcome,
    pub(super) lod: SegmentOutcome,
    pub(super) indirect: SegmentOutcome,
    pub(super) shadow: SegmentOutcome,
    pub(super) cluster: SegmentOutcome,
    pub(super) transparent: SegmentOutcome,
    pub(super) gi: SegmentOutcome,
    pub(super) ssao: SegmentOutcome,
    pub(super) reflection: SegmentOutcome,
    pub(super) bloom: SegmentOutcome,
    pub(super) exposure: SegmentOutcome,
    pub(super) color_scope: SegmentOutcome,
    pub(super) tonemap: SegmentOutcome,
    pub(super) smaa: SegmentOutcome,
}

/// 阶段 2（`prepare_features`）产出的全套录制束与提交后回填元数据。
pub(super) struct PreparedFeatures<'rt, 't> {
    pub(super) ray_tracing: Option<RayTracingFrameDraw<'rt>>,
    pub(super) transparent: Option<TransparentFrame<'t>>,
    pub(super) visibility_ring_ops: VisibilityRingOps,
    pub(super) frustum_cull: Option<CullDraw>,
    pub(super) occlusion: Option<OcclusionDraw>,
    pub(super) lod: Option<LodDraw>,
    pub(super) indirect: Option<IndirectDraw>,
    pub(super) shadow: ShadowFrameDraw,
    pub(super) cluster_build: Option<ClusterBuildDraw>,
    pub(super) ssao: Option<SsaoFrameDraw>,
    pub(super) ssao_set: DescSet,
    pub(super) reflection: Option<ReflectionFrameDraw>,
    pub(super) reflection_submitted: Option<ReflectionSubmitted>,
    pub(super) gi: Option<GiFrameDraw>,
    pub(super) scgi_set: DescSet,
    pub(super) post: PostPrepared,
    pub(super) selection_outline: Option<OutlineFrameDraw>,
    pub(super) debug_lines: Option<DebugLineDraw>,
    pub(super) ui: UiDrawOutput,
    pub(super) outcomes: FrameOutcomes,
    pub(super) visible_among_live: u32,
    pub(super) want_diag_copy: bool,
    pub(super) bound: u32,
    pub(super) submitted_normal_source: u32,
}

/// 打包写入主帧 UBO 的 SCGI 合成参数 `[enable, gi_intensity_bits, so_strength_bits, outdoor_factor_bits]`。
#[must_use]
pub(super) fn compute_scgi_pack(
    settings: &GiSettings,
    scgi_this_frame: bool,
    outdoor_factor: f32,
) -> [u32; 4] {
    let so_strength = if settings.specular_occlusion {
        settings.specular_occlusion_strength.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let outdoor_gate = if outdoor_factor.is_finite() {
        outdoor_factor.clamp(0.0, 1.0)
    } else {
        1.0
    };
    [
        u32::from(scgi_this_frame),
        settings.gi_intensity.clamp(0.0, 4.0).to_bits(),
        so_strength.to_bits(),
        outdoor_gate.to_bits(),
    ]
}

/// 阴影调试模式激活时强制后处理显示模式切到 `Unlit`，避免叠曝光/反射干扰灰度观察。
#[must_use]
pub(super) fn resolve_display_mode(
    render_mode: RenderMode,
    shadow_debug: ShadowDebugMode,
) -> RenderMode {
    if shadow_debug != ShadowDebugMode::Off {
        RenderMode::Unlit
    } else {
        render_mode
    }
}

/// 组装 ② 段 `DeviceStorage` 可见性环清零/默认填充与按需诊断回读拷贝指令。
pub(super) fn build_visibility_ring_ops(
    instances: &mut InstanceTable,
    slot: usize,
    bound: u32,
    flags: (bool, bool, bool, bool),
    clear_lod_slots: Vec<u32>,
) -> Result<VisibilityRingOps, BevyError> {
    let (cull_skipped, occ_skipped, lod_skipped, want_diag_copy) = flags;
    let diag_copy = if want_diag_copy {
        instances
            .prepare_diag_readback(slot, bound)
            .or_fatal("准备可见性诊断回读镜像失败，渲染链无法继续")?
    } else {
        None
    };
    Ok(VisibilityRingOps {
        fill_marks_visible: (cull_skipped && bound > 0)
            .then(|| (instances.mark_buffer(slot), bound)),
        fill_occ_visible: (occ_skipped && bound > 0)
            .then(|| (instances.occ_mark_buffer(slot), bound)),
        clear_lod_slots,
        lod_level_buffer: Some(instances.lod_level_buffer(slot)),
        fill_lod_zero: (lod_skipped && bound > 0)
            .then(|| (instances.lod_level_buffer(slot), bound)),
        diag_copy,
    })
}

/// 将本帧 28 个功能/结构段的状态与已打点 GPU 毫秒写入 [`FrameTrace`]。
pub(super) fn apply_frame_trace(
    frame_trace: &mut FrameTrace,
    outcomes: &FrameOutcomes,
    ibl: &IblSettings,
    sky: &SkySettings,
    latest_sample: Option<&FrameSample>,
) {
    frame_trace.mark(SegmentId::FrameStart, TraceState::Recorded);
    frame_trace.apply(
        SegmentId::Ibl,
        ibl.trace_outcome(sky.enabled, outcomes.trace_ibl_bake),
    );
    frame_trace.apply(SegmentId::RayTracingTlas, outcomes.rt_tlas);
    frame_trace.apply(SegmentId::RayTracingDebug, outcomes.rt_debug);
    frame_trace.apply(SegmentId::FrustumCull, outcomes.frustum_cull);
    frame_trace.apply(SegmentId::HiZOcclusion, outcomes.occlusion);
    frame_trace.apply(SegmentId::Lod, outcomes.lod);
    frame_trace.apply(SegmentId::Indirect, outcomes.indirect);
    frame_trace.apply(SegmentId::ShadowCommands, outcomes.shadow);
    frame_trace.apply(SegmentId::ClusterBuild, outcomes.cluster);
    frame_trace.apply(SegmentId::TransparentCollect, outcomes.transparent);
    frame_trace.mark(SegmentId::ComputeTotal, TraceState::Recorded);
    frame_trace.apply(SegmentId::ShadowDepth, outcomes.shadow);
    frame_trace.mark(SegmentId::GBuffer, TraceState::Recorded);
    frame_trace.apply(SegmentId::Scgi, outcomes.gi);
    frame_trace.apply(SegmentId::Ssao, outcomes.ssao);
    frame_trace.mark(SegmentId::Composite, TraceState::Recorded);
    frame_trace.apply(SegmentId::Ssr, outcomes.reflection);
    frame_trace.apply(SegmentId::TransparentForward, outcomes.transparent);
    frame_trace.mark(SegmentId::HiZReduce, TraceState::Recorded);
    frame_trace.apply(SegmentId::Bloom, outcomes.bloom);
    frame_trace.mark(SegmentId::PostProcess, TraceState::Recorded);
    frame_trace.mark(SegmentId::Submit, TraceState::Recorded);
    frame_trace.apply(
        SegmentId::SubSky,
        sky.trace_outcome(outcomes.render_mode == RenderMode::Lambert),
    );
    frame_trace.apply(SegmentId::SubExposure, outcomes.exposure);
    frame_trace.apply(SegmentId::SubColorScope, outcomes.color_scope);
    frame_trace.apply(SegmentId::SubTonemap, outcomes.tonemap);
    frame_trace.apply(SegmentId::SubSmaa, outcomes.smaa);

    if let Some(sample) = latest_sample {
        frame_trace.set_ms(SegmentId::Ibl, sample.gpu_ibl_capture_ms);
        frame_trace.set_ms(SegmentId::RayTracingTlas, sample.gpu_ray_tracing_tlas_ms);
        frame_trace.set_ms(SegmentId::RayTracingDebug, sample.gpu_ray_tracing_rays_ms);
        frame_trace.set_ms(SegmentId::ComputeTotal, sample.gpu_compute_ms);
        frame_trace.set_ms(SegmentId::ShadowCommands, sample.gpu_shadow_build_ms);
        frame_trace.set_ms(SegmentId::ShadowDepth, sample.gpu_shadow_ms);
        frame_trace.set_ms(SegmentId::GBuffer, sample.gpu_gbuffer_ms);
        frame_trace.set_ms(SegmentId::Scgi, sample.gpu_gi_ms);
        frame_trace.set_ms(SegmentId::Ssao, sample.gpu_ssao_ms);
        frame_trace.set_ms(SegmentId::Composite, sample.gpu_composite_ms);
        frame_trace.set_ms(SegmentId::Ssr, sample.gpu_ssr_ms);
        frame_trace.set_ms(SegmentId::TransparentForward, sample.gpu_transparent_ms);
        frame_trace.set_ms(SegmentId::HiZReduce, sample.gpu_hiz_ms);
        frame_trace.set_ms(SegmentId::PostProcess, sample.gpu_present_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_outcomes(gi: SegmentOutcome) -> FrameOutcomes {
        FrameOutcomes {
            trace_ibl_bake: false,
            render_mode: RenderMode::Lambert,
            rt_tlas: SegmentOutcome::Recorded,
            rt_debug: SegmentOutcome::Disabled("off"),
            frustum_cull: SegmentOutcome::Recorded,
            occlusion: SegmentOutcome::Recorded,
            lod: SegmentOutcome::Recorded,
            indirect: SegmentOutcome::Recorded,
            shadow: SegmentOutcome::Recorded,
            cluster: SegmentOutcome::Recorded,
            transparent: SegmentOutcome::AutoSkipped("no transparent"),
            gi,
            ssao: SegmentOutcome::Recorded,
            reflection: SegmentOutcome::Recorded,
            bloom: SegmentOutcome::Recorded,
            exposure: SegmentOutcome::Recorded,
            color_scope: SegmentOutcome::Disabled("off"),
            tonemap: SegmentOutcome::Recorded,
            smaa: SegmentOutcome::Recorded,
        }
    }

    #[test]
    fn scgi_pack_clamps_intensity_and_gates_specular_occlusion() {
        let settings = GiSettings {
            gi_intensity: 9.5,
            specular_occlusion: true,
            specular_occlusion_strength: 1.5,
            ..GiSettings::default()
        };
        let pack = compute_scgi_pack(&settings, true, 0.0);
        assert_eq!(pack[0], 1);
        assert_eq!(f32::from_bits(pack[1]), 4.0);
        assert_eq!(f32::from_bits(pack[2]), 1.0);
        assert_eq!(f32::from_bits(pack[3]), 0.0);

        let pack_outdoor = compute_scgi_pack(&settings, true, 1.5);
        assert_eq!(f32::from_bits(pack_outdoor[3]), 1.0);
        let pack_nan = compute_scgi_pack(&settings, true, f32::NAN);
        assert_eq!(f32::from_bits(pack_nan[3]), 1.0);

        let off = GiSettings {
            specular_occlusion: false,
            specular_occlusion_strength: 0.8,
            ..settings
        };
        let pack_off = compute_scgi_pack(&off, false, 0.5);
        assert_eq!(pack_off[0], 0);
        assert_eq!(f32::from_bits(pack_off[2]), 0.0);
        assert_eq!(f32::from_bits(pack_off[3]), 0.5);
    }

    #[test]
    fn shadow_debug_mode_overrides_display_mode_to_unlit() {
        assert_eq!(
            resolve_display_mode(RenderMode::Lambert, ShadowDebugMode::Off),
            RenderMode::Lambert
        );
        assert_eq!(
            resolve_display_mode(RenderMode::Lambert, ShadowDebugMode::Cascades),
            RenderMode::Unlit
        );
    }

    #[test]
    fn frame_trace_covers_all_segments_and_records_frozen_gi_as_auto_skipped() {
        let mut trace = FrameTrace::default();
        trace.begin_frame();
        let sample = FrameSample {
            gpu_gi_ms: 1.25,
            gpu_ssao_ms: 0.35,
            gpu_composite_ms: 0.42,
            gpu_ssr_ms: 0.85,
            gpu_transparent_ms: 0.18,
            gpu_lighting_ms: 0.60,
            ..FrameSample::default()
        };
        apply_frame_trace(
            &mut trace,
            &sample_outcomes(SegmentOutcome::AutoSkipped("静态收敛冻结")),
            &IblSettings::default(),
            &SkySettings::default(),
            Some(&sample),
        );
        for id in SegmentId::ALL {
            assert_ne!(
                trace.status(id).state,
                TraceState::Unknown,
                "{} 不得残留 Unknown",
                id.label()
            );
        }
        let scgi = trace.status(SegmentId::Scgi);
        assert_eq!(scgi.state, TraceState::AutoSkipped);
        assert_eq!(scgi.reason, Some("静态收敛冻结"));
        assert_eq!(scgi.ms, Some(1.25));
        assert_eq!(trace.status(SegmentId::Ssao).ms, Some(0.35));
        assert_eq!(trace.status(SegmentId::Composite).ms, Some(0.42));
        assert_eq!(trace.status(SegmentId::Ssr).ms, Some(0.85));
        assert_eq!(trace.status(SegmentId::TransparentForward).ms, Some(0.18));
    }
}
