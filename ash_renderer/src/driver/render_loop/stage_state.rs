//! `draw_frame` 四阶段之间传递的结构化中间态与追踪落账辅助：
//! [`ScenePrepared`]（阶段 1 产出）、[`PreparedFeatures`]（阶段 2 产出）、
//! [`FrameOutcomes`]（追踪自报汇总）及纯函数契约工具。

use bevy::prelude::*;

use crate::{
    common::error_syntax::ResultTierExt,
    driver::{
        render_loop::prepare::UiDrawOutput,
        view::{FrameLight, FrameView},
    },
    render::{
        debug_draw_prep::{DebugLineDraw, OutlineFrameDraw},
        visibility_prep::{CullDraw, IndirectDraw, LodDraw, OcclusionDraw},
        ClusterBuildDraw, FrameSample, FrameTrace, InstanceTable, PostPrepared,
        RayTracingFrameDraw, RenderFeatureHost, RenderMode, SegmentId, SegmentOutcome, SkySettings,
        TraceState, TransparentFrame, VisibilityRingOps,
    },
};

/// `run_scene_stage` 的聚合产出：相机/灯光、单一权威 `scene_clean` 与四环写入元数据。
pub(super) struct ScenePrepared {
    pub(super) view: FrameView,
    pub(super) light: FrameLight,
    pub(super) render_mode: RenderMode,
    pub(super) scene_aabb: Option<(Vec3, Vec3)>,
    pub(super) scene_extents: Vec3,
    pub(super) scene_clean: bool,
    pub(super) geometry_clean: bool,
    pub(super) shadow_scene_clean: bool,
    pub(super) emissive_scene_clean: bool,
    pub(super) streaming_active: bool,
    pub(super) volume_aabb_ready: bool,
    pub(super) model_only: bool,
    pub(super) lod_pending: bool,
    pub(super) dirty_models: Vec<Entity>,
    pub(super) emissive_changed_slots: Vec<u32>,
    pub(super) dirty_model_bounds: Vec<[f32; 4]>,
    pub(super) pending_rows: usize,
    pub(super) indirect_count: u32,
    pub(super) has_transparent_material: bool,
    pub(super) clear_lod_slots: Vec<u32>,
}

/// 各直管功能段自报追踪结论的集中快照（供帧尾 `apply_frame_trace` 落账；托管特性由 `RenderFeatureHost` 自报）。
#[derive(Clone, Copy, Debug)]
pub(super) struct FrameOutcomes {
    pub(super) render_mode: RenderMode,
    pub(super) rt_tlas: SegmentOutcome,
    pub(super) rt_debug: SegmentOutcome,
    pub(super) frustum_cull: SegmentOutcome,
    pub(super) occlusion: SegmentOutcome,
    pub(super) lod: SegmentOutcome,
    pub(super) indirect: SegmentOutcome,
    pub(super) cluster: SegmentOutcome,
    pub(super) transparent: SegmentOutcome,
    pub(super) bloom: SegmentOutcome,
    pub(super) exposure: SegmentOutcome,
    pub(super) color_scope: SegmentOutcome,
    pub(super) tonemap: SegmentOutcome,
    pub(super) smaa: SegmentOutcome,
    pub(super) debug_overlay: SegmentOutcome,
}

/// `run_feature_stage` 产出的全套录制束与提交后回填元数据。
pub(super) struct PreparedFeatures<'rt, 't> {
    pub(super) ray_tracing: Option<RayTracingFrameDraw<'rt>>,
    pub(super) transparent: Option<TransparentFrame<'t>>,
    pub(super) visibility_ring_ops: VisibilityRingOps,
    pub(super) frustum_cull: Option<CullDraw>,
    pub(super) occlusion: Option<OcclusionDraw>,
    pub(super) lod: Option<LodDraw>,
    pub(super) indirect: Option<IndirectDraw>,
    pub(super) cluster_build: Option<ClusterBuildDraw>,
    pub(super) post: PostPrepared,
    pub(super) selection_outline: Option<OutlineFrameDraw>,
    pub(super) debug_lines: Option<DebugLineDraw>,
    pub(super) ui: UiDrawOutput,
    pub(super) outcomes: FrameOutcomes,
    pub(super) visible_among_live: u32,
    pub(super) want_diag_copy: bool,
    pub(super) bound: u32,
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

/// 将本帧全部阶段的自报状态、独立托管通道摘要与已打点 GPU 毫秒写入 [`FrameTrace`]
/// （GPU 毫秒按 `FRAME_STAGES` 单一真源自动填充）。
pub(super) fn apply_frame_trace(
    frame_trace: &mut FrameTrace,
    outcomes: &FrameOutcomes,
    sky: &SkySettings,
    feature_host: &RenderFeatureHost,
    latest_sample: Option<&FrameSample>,
) {
    frame_trace.mark(SegmentId::FrameStart, TraceState::Recorded);
    frame_trace.mark(SegmentId::ComputeTotal, TraceState::Recorded);
    // 已迁入统一托管器的特性阶段先置兜底态，随后由 `feature_host.write_trace` 写入实时自报状态。
    let host_missing = SegmentOutcome::NotReady("托管器未注册");
    frame_trace.apply(SegmentId::Ibl, host_missing);
    frame_trace.apply(SegmentId::RayTracingTlas, outcomes.rt_tlas);
    frame_trace.apply(SegmentId::RayTracingDebug, outcomes.rt_debug);
    frame_trace.apply(SegmentId::FrustumCull, outcomes.frustum_cull);
    frame_trace.apply(SegmentId::HiZOcclusion, outcomes.occlusion);
    frame_trace.apply(SegmentId::Lod, outcomes.lod);
    frame_trace.apply(SegmentId::Indirect, outcomes.indirect);
    frame_trace.apply(SegmentId::ShadowCommands, host_missing);
    frame_trace.apply(SegmentId::ClusterBuild, outcomes.cluster);
    frame_trace.apply(SegmentId::TransparentCollect, outcomes.transparent);
    frame_trace.apply(SegmentId::ShadowDepth, host_missing);
    frame_trace.mark(SegmentId::GBuffer, TraceState::Recorded);
    frame_trace.apply(SegmentId::Scgi, host_missing);
    frame_trace.apply(SegmentId::Ssao, host_missing);
    frame_trace.apply(SegmentId::ScreenShadow, host_missing);
    frame_trace.mark(SegmentId::Composite, TraceState::Recorded);
    frame_trace.apply(
        SegmentId::SubSky,
        sky.trace_outcome(outcomes.render_mode == RenderMode::Lambert),
    );
    frame_trace.apply(SegmentId::Ssr, host_missing);
    frame_trace.apply(SegmentId::TransparentForward, outcomes.transparent);
    frame_trace.mark(SegmentId::HiZReduce, TraceState::Recorded);
    frame_trace.apply(SegmentId::Bloom, outcomes.bloom);
    frame_trace.mark(SegmentId::PostProcess, TraceState::Recorded);
    frame_trace.apply(SegmentId::SubExposure, outcomes.exposure);
    frame_trace.apply(SegmentId::SubColorScope, outcomes.color_scope);
    frame_trace.apply(SegmentId::SubTonemap, outcomes.tonemap);
    frame_trace.apply(SegmentId::SubSmaa, outcomes.smaa);
    frame_trace.apply(SegmentId::DebugOverlay, outcomes.debug_overlay);
    frame_trace.mark(SegmentId::Submit, TraceState::Recorded);
    feature_host.write_trace(frame_trace);

    if let Some(sample) = latest_sample {
        frame_trace.apply_gpu_sample(sample);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_outcomes() -> FrameOutcomes {
        FrameOutcomes {
            render_mode: RenderMode::Lambert,
            rt_tlas: SegmentOutcome::Recorded,
            rt_debug: SegmentOutcome::Disabled("off"),
            frustum_cull: SegmentOutcome::Recorded,
            occlusion: SegmentOutcome::Recorded,
            lod: SegmentOutcome::Recorded,
            indirect: SegmentOutcome::Recorded,
            cluster: SegmentOutcome::Recorded,
            transparent: SegmentOutcome::AutoSkipped("no transparent"),
            bloom: SegmentOutcome::Recorded,
            exposure: SegmentOutcome::Recorded,
            color_scope: SegmentOutcome::Disabled("off"),
            tonemap: SegmentOutcome::Recorded,
            smaa: SegmentOutcome::Recorded,
            debug_overlay: SegmentOutcome::Recorded,
        }
    }

    #[test]
    fn frame_trace_covers_all_segments_and_applies_gpu_timings() {
        let mut trace = FrameTrace::default();
        trace.begin_frame();
        let sample = FrameSample {
            gpu_gi_ms: 1.25,
            gpu_ssao_ms: 0.35,
            gpu_shadow_eval_ms: 0.27,
            gpu_composite_ms: 0.42,
            gpu_ssr_ms: 0.85,
            gpu_transparent_ms: 0.18,
            gpu_lighting_ms: 0.60,
            ..FrameSample::default()
        };
        let host = RenderFeatureHost::default();
        apply_frame_trace(
            &mut trace,
            &sample_outcomes(),
            &SkySettings::default(),
            &host,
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
        assert_eq!(trace.status(SegmentId::Scgi).ms, Some(1.25));
        assert_eq!(trace.status(SegmentId::Ssao).ms, Some(0.35));
        assert_eq!(trace.status(SegmentId::ScreenShadow).ms, Some(0.27));
        assert_eq!(trace.status(SegmentId::Composite).ms, Some(0.42));
        assert_eq!(trace.status(SegmentId::Ssr).ms, Some(0.85));
        assert_eq!(trace.status(SegmentId::TransparentForward).ms, Some(0.18));
    }
}
